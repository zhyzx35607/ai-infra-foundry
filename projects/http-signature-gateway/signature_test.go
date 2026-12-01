package httpsig

import (
	"errors"
	"io"
	"net/http"
	"strings"
	"testing"
	"time"
)

type testKeys map[string]KeyRecord

func (k testKeys) Resolve(id string) (KeyRecord, bool) { v, ok := k[id]; return v, ok }

func TestVerifyValidReplayTamperExpiryAndLimit(t *testing.T) {
	now := time.Now().UTC()
	body := []byte(`{"ok":true}`)
	secret := []byte("test-secret-material-at-least-16")
	p := Params{KeyID: "k1", Algorithm: "hmac-sha256", Created: now.Add(-time.Second), Expires: now.Add(time.Minute), Nonce: "n-1", Components: []string{"@method", "@authority", "@path", "content-digest", "content-type"}}
	newRequest := func(body string) *http.Request {
		r, _ := http.NewRequest("POST", "https://example.test/hook", strings.NewReader(body))
		r.Host = "example.test"
		r.Header.Set("Content-Type", "application/json")
		r.Header.Set("Content-Digest", DigestHeader([]byte(body)))
		return r
	}
	sig, err := Sign(newRequest(string(body)), p, body, secret)
	if err != nil {
		t.Fatal(err)
	}
	cases := []struct {
		name   string
		params Params
		body   string
		max    int64
		want   ErrorCode
	}{
		{name: "tampered", params: p, body: `{"ok":false}`, max: 64, want: ErrSignature},
		{name: "expired", params: Params{KeyID: p.KeyID, Algorithm: p.Algorithm, Created: p.Created, Expires: now.Add(-time.Second), Nonce: "n-expired", Components: p.Components}, body: string(body), max: 64, want: ErrExpired},
		{name: "over-limit", params: p, body: strings.Repeat("x", 65), max: 64, want: ErrBodyTooLarge},
	}
	v := Verifier{Keys: testKeys{"k1": {ID: "k1", Secret: secret}}, Replay: NewMemoryReplayCache(), Now: func() time.Time { return now }, MaxBodyBytes: 64}
	if err := v.Verify(newRequest(string(body)), p, sig); err != nil {
		t.Fatalf("valid request: %v", err)
	}
	if err := v.Verify(newRequest(string(body)), p, sig); !isCode(err, ErrReplay) {
		t.Fatalf("replay outcome: %v", err)
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			vv := v
			vv.Replay = NewMemoryReplayCache()
			vv.MaxBodyBytes = tc.max
			err := vv.Verify(newRequest(tc.body), tc.params, sig)
			if !isCode(err, tc.want) {
				t.Fatalf("got %v, want %s", err, tc.want)
			}
		})
	}
}

func TestStreamingLimitAndCanonicalRules(t *testing.T) {
	reader := &countReader{r: strings.NewReader(strings.Repeat("z", 10000))}
	if _, err := digestBounded(reader, 32); !isCode(err, ErrBodyTooLarge) {
		t.Fatalf("got %v", err)
	}
	if reader.n != 33 {
		t.Fatalf("read %d bytes, want exactly limit+1", reader.n)
	}
	r, _ := http.NewRequest("GET", "https://example.test/", nil)
	_, err := CanonicalBase(r, Params{Components: []string{"@METHOD"}}, make([]byte, 32))
	if !isCode(err, ErrMalformed) {
		t.Fatalf("uppercase component accepted: %v", err)
	}
}

type countReader struct {
	r io.Reader
	n int
}

func (c *countReader) Read(p []byte) (int, error) { n, e := c.r.Read(p); c.n += n; return n, e }
func isCode(err error, code ErrorCode) bool {
	var ve *VerifyError
	return errors.As(err, &ve) && ve.Code == code
}
