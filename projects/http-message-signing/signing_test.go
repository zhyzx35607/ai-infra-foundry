package signing

import (
	"net/http"
	"net/http/httptest"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func fixture(at time.Time) (*Signer, *http.Request, []byte, []string) {
	secret := []byte("fixture-secret")
	clock := func() time.Time { return at }
	s := &Signer{Keys: StaticKeyring{"key-v2": secret}, Nonces: NewMemoryNonceStore(), MaxSkew: 30 * time.Second, Clock: clock}
	body := []byte(`{"ok":true}`)
	r := httptest.NewRequest("POST", "https://EXAMPLE.test/api/v1?b=2&a=1", nil)
	r.Header.Set("X-Request-Id", "  abc   123 ")
	err := s.Sign(r, body, Key{ID: "key-v2", Secret: secret}, SignOptions{Timestamp: at, Nonce: "nonce-1", SignedHeaders: []string{"x-request-id"}})
	if err != nil {
		panic(err)
	}
	return s, r, body, []string{"X-Request-Id"}
}
func TestCanonicalFixture(t *testing.T) {
	s, r, body, names := fixture(time.Now().Truncate(time.Second))
	_ = s
	got, err := Canonicalize(CanonicalRequest{Method: r.Method, Authority: requestAuthority(r), Path: requestPath(r), Headers: r.Header, SignedHeaders: names, Body: body})
	if err != nil {
		t.Fatal(err)
	}
	want := "http-message-signature-v1\nPOST\nexample.test\n/api/v1?b=2&a=1\nx-request-id:abc 123\n" + "4062edaf750fb8074e7e83e0c9028c94e32468a8b6f1614774328ef045150f93\n"
	if string(got) != want {
		t.Fatalf("canonical mismatch\n got %q\nwant %q", got, want)
	}
}
func TestVerifyTamperingExpiryAndRotation(t *testing.T) {
	at := time.Now().Truncate(time.Second)
	s, r, body, names := fixture(at)
	if err := s.Verify(r, body, names); err != nil {
		t.Fatalf("first verify: %v", err)
	}
	if err := s.Verify(r, body, names); err == nil || err.(*Failure).Reason != "replay" {
		t.Fatalf("expected replay, got %v", err)
	}
	s2, r2, body2, names2 := fixture(at)
	body2 = append(body2, ' ')
	if err := s2.Verify(r2, body2, names2); err == nil || err.(*Failure).Reason != "bad_signature" {
		t.Fatalf("expected bad signature, got %v", err)
	}
	s3, r3, body3, names3 := fixture(at)
	s3.Clock = func() time.Time { return at.Add(time.Minute) }
	if err := s3.Verify(r3, body3, names3); err == nil || err.(*Failure).Reason != "timestamp_out_of_window" {
		t.Fatalf("expected expired timestamp, got %v", err)
	}
	s4, r4, body4, names4 := fixture(at)
	s4.Keys = StaticKeyring{"key-v3": []byte("new-key")}
	if err := s4.Verify(r4, body4, names4); err == nil || err.(*Failure).Reason != "unknown_key" {
		t.Fatalf("expected key rotation failure, got %v", err)
	}
}
func TestConcurrentNonceReplayRejected(t *testing.T) {
	at := time.Now().Truncate(time.Second)
	s, r, body, names := fixture(at)
	const workers = 64
	var successes atomic.Int32
	var wg sync.WaitGroup
	for i := 0; i < workers; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			if s.Verify(r, body, names) == nil {
				successes.Add(1)
			}
		}()
	}
	wg.Wait()
	if got := successes.Load(); got != 1 {
		t.Fatalf("accepted %d concurrent replays, want exactly one", got)
	}
}
