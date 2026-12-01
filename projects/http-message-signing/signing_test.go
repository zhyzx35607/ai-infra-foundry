package signing

import (
	"errors"
	"net/http"
	"net/url"
	"sync"
	"testing"
	"time"
)

func fixture(t *testing.T) (*Signer, *http.Request, []byte, []string, time.Time) {
	t.Helper()
	now := time.Unix(1_735_689_600, 0).UTC()
	secret := []byte("0123456789abcdef0123456789abcdef")
	keys, err := NewKeyring(map[string][]byte{"old": secret, "current": []byte("abcdef0123456789abcdef0123456789")})
	if err != nil {
		t.Fatal(err)
	}
	verifier := &Signer{Keys: keys, Nonces: NewMemoryNonceStore(), MaxSkew: 2 * time.Minute, Now: func() time.Time { return now }}
	u, _ := url.Parse("https://example.test/v1/items?limit=2")
	req := &http.Request{Method: "post", URL: u, Host: "example.test", Header: make(http.Header)}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("X-Tenant", "  alpha   team ")
	body := []byte(`{"ok":true}`)
	if err := (&Signer{KeyID: "old", Secret: secret, Now: func() time.Time { return now }}).Sign(req, body, "nonce-1", []string{"content-type", "x-tenant"}); err != nil {
		t.Fatal(err)
	}
	return verifier, req, body, []string{"x-tenant", "content-type"}, now
}

func TestCanonicalFixtureAndVerification(t *testing.T) {
	verifier, req, body, names, _ := fixture(t)
	canonical, err := CanonicalRequest(Request{Method: "post", Authority: "example.test", Path: "/v1/items?limit=2", Headers: req.Header, HeaderNames: names, Body: body, Timestamp: time.Unix(1_735_689_600, 0), Nonce: "nonce-1"})
	if err != nil {
		t.Fatal(err)
	}
	want := "http-request-signature-v1\nPOST\nexample.test\n/v1/items?limit=2\ncontent-type:application/json\nx-tenant:alpha team\ntimestamp:1735689600\nnonce:nonce-1\ncontent-sha256:4062edaf750fb8074e7e83e0c9028c94e32468a8b6f1614774328ef045150f93\n"
	if string(canonical) != want {
		t.Fatalf("canonical mismatch\n got %q\nwant %q", canonical, want)
	}
	if err := verifier.Verify(req, body, names); err != nil {
		t.Fatalf("verify: %v", err)
	}
	if err := verifier.Verify(req, body, names); !errors.Is(err, ErrReplay) {
		t.Fatalf("replay reason = %v", err)
	}
}

func TestBodyTamperingTimestampAndRotation(t *testing.T) {
	verifier, req, body, names, now := fixture(t)
	if err := verifier.Verify(req, []byte(`{"ok":false}`), names); !errors.Is(err, ErrInvalidMAC) {
		t.Fatalf("tamper reason = %v", err)
	}
	req.Header.Set(HeaderTimestamp, "1735689479")
	if err := verifier.Verify(req, body, names); !errors.Is(err, ErrTimestamp) {
		t.Fatalf("expired reason = %v", err)
	}
	req.Header.Set(HeaderTimestamp, "1735689600")
	newSecret := []byte("rotation-key-material-0123456789")
	if err := verifier.Keys.(*StaticKeyring).Rotate("next", newSecret); err != nil {
		t.Fatal(err)
	}
	newReq := req.Clone(req.Context())
	newReq.Header = req.Header.Clone()
	newReq.Header.Del(HeaderSignature)
	if err := (&Signer{KeyID: "next", Secret: newSecret, Now: func() time.Time { return now }}).Sign(newReq, body, "nonce-2", names); err != nil {
		t.Fatal(err)
	}
	if err := verifier.Verify(newReq, body, names); err != nil {
		t.Fatalf("rotated key verify: %v", err)
	}
}

func TestConcurrentReplayOnlyOneAccepted(t *testing.T) {
	verifier, req, body, names, _ := fixture(t)
	var wg sync.WaitGroup
	results := make(chan error, 32)
	for i := 0; i < cap(results); i++ {
		wg.Add(1)
		go func() { defer wg.Done(); results <- verifier.Verify(req, body, names) }()
	}
	wg.Wait()
	close(results)
	accepted, replayed := 0, 0
	for err := range results {
		if err == nil {
			accepted++
		} else if errors.Is(err, ErrReplay) {
			replayed++
		} else {
			t.Errorf("unexpected verify error: %v", err)
		}
	}
	if accepted != 1 || replayed != 31 {
		t.Fatalf("accepted=%d replayed=%d", accepted, replayed)
	}
}
