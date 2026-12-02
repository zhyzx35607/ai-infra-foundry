package multipart

import (
	"strings"
	"testing"
)

func TestReplayStableDuplicateInterruptedAndExpiry(t *testing.T) {
	trace := strings.Join([]string{
		`{"id":"c1","type":"create","upload_id":"u1","at":1,"expires_at":10}`,
		`{"id":"p1","type":"part","upload_id":"u1","at":2,"part_number":1,"etag":"e1","checksum":"sha256:x","idempotency_key":"k1"}`,
		`{"id":"p1","type":"part","upload_id":"u1","at":2,"part_number":1,"etag":"e1","checksum":"sha256:x","idempotency_key":"k1"}`,
		`{"id":"s1","type":"complete_start","upload_id":"u1","at":3,"idempotency_key":"complete-k"}`,
		`{"id":"c2","type":"complete","upload_id":"u1","at":4,"idempotency_key":"wrong"}`,
		`{"id":"c2","type":"complete","upload_id":"u1","at":4,"idempotency_key":"wrong"}`,
		`{"id":"c2-retry","type":"complete","upload_id":"u1","at":5,"idempotency_key":"complete-k"}`,
		`{"id":"c3","type":"create","upload_id":"u2","at":1,"expires_at":10}`,
		`{"id":"e2","type":"expire","upload_id":"u2","at":10}`,
	}, "\n")
	a, b := Replay(strings.NewReader(trace)), Replay(strings.NewReader(trace))
	if a.Hash() != b.Hash() {
		t.Fatal("snapshot hash changed across replay")
	}
	if a.Uploads["u1"].Status != UploadCompleted || a.Uploads["u2"].Status != UploadExpired {
		t.Fatalf("unexpected terminal states: %s %s", a.Uploads["u1"].Status, a.Uploads["u2"].Status)
	}
	if len(a.Errors) != 2 {
		t.Fatalf("expected both rejected completion deliveries, got %v", a.Errors)
	}
}

func TestConflictingRetryAndAbortFencing(t *testing.T) {
	s := NewState()
	for _, e := range []Event{{ID: "c", Type: "create", UploadID: "u", At: 1, ExpiresAt: 20}, {ID: "p", Type: "part", UploadID: "u", At: 2, PartNumber: 1, ETag: "a", IdempotencyKey: "k"}} {
		if err := s.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if err := s.Apply(Event{ID: "p2", Type: "part", UploadID: "u", At: 3, PartNumber: 1, ETag: "b", IdempotencyKey: "k"}); err == nil {
		t.Fatal("expected retry conflict")
	}
	if err := s.Apply(Event{ID: "a", Type: "abort", UploadID: "u", At: 4}); err != nil {
		t.Fatal(err)
	}
	if err := s.Apply(Event{ID: "a2", Type: "abort", UploadID: "u", At: 5}); err == nil {
		t.Fatal("expected abort fence")
	}
	if len(s.Conflicts) != 1 {
		t.Fatalf("expected conflict inspection, got %v", s.Conflicts)
	}
}
