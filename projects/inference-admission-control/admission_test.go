package admission

import (
	"bytes"
	"encoding/json"
	"strings"
	"testing"
)

func TestReplayBudgetsDeadlinesAndDeterminism(t *testing.T) {
	input := `{"config":{"queue_capacity":2,"capacity":1,"tenants":{"t":{"budget":8}}}}
{"request":{"id":"one","tenant":"t","at":0,"deadline":10,"prompt_tokens":2,"generation_tokens":3,"service_seconds":5}}
{"request":{"id":"two","tenant":"t","at":0,"deadline":3,"prompt_tokens":1,"generation_tokens":1,"service_seconds":4}}
{"request":{"id":"three","tenant":"t","at":0,"prompt_tokens":1,"generation_tokens":2,"service_seconds":1}}`
	trace, err := ReadJSONL(strings.NewReader(input))
	if err != nil {
		t.Fatal(err)
	}
	run := func() string {
		e, err := New(trace.Config)
		if err != nil {
			t.Fatal(err)
		}
		d, s, err := e.Replay(trace.Requests)
		if err != nil {
			t.Fatal(err)
		}
		if s.QueuePeak != 1 {
			t.Fatalf("queue peak=%d", s.QueuePeak)
		}
		var b bytes.Buffer
		if err := WriteReport(&b, d, s); err != nil {
			t.Fatal(err)
		}
		return b.String()
	}
	a, b := run(), run()
	if a != b {
		t.Fatalf("unstable report\n%s\n%s", a, b)
	}
	var report struct {
		Decisions []Decision `json:"decisions"`
		Deadline  int        `json:"deadline_outcomes"`
	}
	if err := json.Unmarshal([]byte(a), &report); err != nil {
		t.Fatal(err)
	}
	if report.Deadline != 1 || report.Decisions[1].Status != "defer" || report.Decisions[2].Status != "accept" {
		t.Fatalf("unexpected report: %s", a)
	}
}
func TestAtomicReservationReleaseAndExpiration(t *testing.T) {
	e, err := New(Config{Capacity: 1, Tenants: map[string]TenantLimit{"t": {Budget: 10}}})
	if err != nil {
		t.Fatal(err)
	}
	if _, err = e.Reserve("x", "t", 7, 0, 5); err != nil {
		t.Fatal(err)
	}
	if _, err = e.Reserve("y", "t", 4, 1, 6); err == nil {
		t.Fatal("overcommitted budget")
	}
	if err = e.Release("x"); err != nil {
		t.Fatal(err)
	}
	if _, err = e.Reserve("y", "t", 4, 1, 6); err != nil {
		t.Fatal(err)
	}
	if _, err = e.Reserve("z", "t", 7, 6, 9); err != nil {
		t.Fatalf("expired reservation not released: %v", err)
	}
}
