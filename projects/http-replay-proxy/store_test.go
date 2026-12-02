package replay

import (
	"net/http"
	"os"
	"path/filepath"
	"testing"
)

func TestStoreRecoveryAndDeterministicFind(t *testing.T) {
	path := filepath.Join(t.TempDir(), "capture.jsonl")
	s, err := OpenStore(path, 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	first := Interaction{Key: "same", StatusCode: 201, ResponseBody: []byte("first")}
	if err := s.Append(first); err != nil {
		t.Fatal(err)
	}
	if err := s.Append(Interaction{Key: "same", StatusCode: 202, ResponseBody: []byte("later")}); err != nil {
		t.Fatal(err)
	}
	if err := s.Close(); err != nil {
		t.Fatal(err)
	}
	f, err := os.OpenFile(path, os.O_APPEND|os.O_WRONLY, 0600)
	if err != nil {
		t.Fatal(err)
	}
	_, _ = f.Write([]byte(`{"checksum":"truncated"`))
	_ = f.Close()
	s, err = OpenStore(path, 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	got, ok := s.Find("same")
	if !ok || got.StatusCode != 201 || string(got.ResponseBody) != "first" {
		t.Fatalf("unexpected deterministic match: %#v, %v", got, ok)
	}
	stats := s.Stats()
	if stats.Records != 2 || !stats.RecoveredTail {
		t.Fatalf("unexpected recovery stats: %+v", stats)
	}
	if err := s.Append(Interaction{Key: "after", StatusCode: 204}); err != nil {
		t.Fatal(err)
	}
}

func TestCanonicalKeyAndRedaction(t *testing.T) {
	h1, h2 := http.Header{"X-Tenant": {"acme"}}, http.Header{"x-tenant": {"acme"}}
	k1, err := CanonicalKey("get", "HTTP://Example.COM:80/a?z=2&a=1", h1, []byte("body"), []string{"X-Tenant"})
	if err != nil {
		t.Fatal(err)
	}
	k2, err := CanonicalKey("GET", "http://example.com/a?a=1&z=2", h2, []byte("body"), []string{"x-tenant"})
	if err != nil {
		t.Fatal(err)
	}
	if k1 != k2 {
		t.Fatalf("equivalent requests differ: %s != %s", k1, k2)
	}
	cleanHeaders, cleanBody, decisions := Redact(http.Header{"Authorization": {"Bearer secret"}}, []byte(`{"token":"secret"}`), []RedactionRule{{Header: "authorization"}, {Pattern: `secret`}})
	if cleanHeaders.Get("Authorization") != "" || string(cleanBody) != `{"token":"[REDACTED]"}` || len(decisions) != 2 {
		t.Fatalf("redaction failed: %v %s %#v", cleanHeaders, cleanBody, decisions)
	}
}
