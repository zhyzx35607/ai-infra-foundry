package simulator

import (
	"bytes"
	"encoding/json"
	"errors"
	"testing"
)

func TestHierarchyDelaysAndConservesTokens(t *testing.T) {
	policy := Policy{Buckets: []Bucket{{ID: "root", Capacity: 3, RefillRate: 1}, {ID: "child", Parent: "root", Capacity: 2, RefillRate: 2}}}
	requests := []Request{{ID: "a", At: 0, Bucket: "child", Cost: 2}, {ID: "b", At: 0, Bucket: "child", Cost: 2}}
	got, err := Simulate(policy, requests, Config{})
	if err != nil {
		t.Fatal(err)
	}
	if got.Outcomes[0].Status != "admitted" || got.Outcomes[1].Status != "delayed" || got.Outcomes[1].AdmittedAt != 1_000_000_000 {
		t.Fatalf("unexpected outcomes: %+v", got.Outcomes)
	}
	for _, b := range got.Buckets {
		if b.Consumed+b.FinalTokens > b.Capacity+b.Refilled {
			t.Fatalf("token conservation violated: %+v", b)
		}
		if b.FinalTokens < 0 || b.FinalTokens > b.Capacity {
			t.Fatalf("invalid final balance: %+v", b)
		}
	}
}

func TestSeededReplayIsDeterministic(t *testing.T) {
	p := Policy{Buckets: []Bucket{{ID: "api", Capacity: 9, RefillRate: 7}}}
	req := Generate(9182, 100, "api", 20_000_000_000, 5)
	a, err := Simulate(p, req, Config{})
	if err != nil {
		t.Fatal(err)
	}
	b, err := Simulate(p, req, Config{})
	if err != nil {
		t.Fatal(err)
	}
	ja, _ := json.Marshal(a)
	jb, _ := json.Marshal(b)
	if !bytes.Equal(ja, jb) {
		t.Fatal("same seeded workload produced different outcomes")
	}
}

func TestRequestTooLargeRejectedAndEventBounded(t *testing.T) {
	p := Policy{Buckets: []Bucket{{ID: "b", Capacity: 2, RefillRate: 1}}}
	got, err := Simulate(p, []Request{{ID: "large", Bucket: "b", Cost: 3}}, Config{})
	if err != nil {
		t.Fatal(err)
	}
	if got.Outcomes[0].Status != "rejected" {
		t.Fatalf("expected rejection, got %+v", got.Outcomes[0])
	}
	_, err = Simulate(p, []Request{{ID: "wait", Bucket: "b", Cost: 2}, {ID: "wait2", Bucket: "b", Cost: 2}}, Config{MaxEvents: 2})
	if !errors.Is(err, ErrEventLimit) {
		t.Fatalf("expected event limit, got %v", err)
	}
}

func TestFairnessIncludesEachRequestAndUnservedDemand(t *testing.T) {
	p := Policy{Buckets: []Bucket{{ID: "b", Capacity: 2, RefillRate: 0}}}
	requests := []Request{
		{ID: "served", Bucket: "b", Cost: 1, Weight: 1},
		{ID: "rejected", Bucket: "b", Cost: 3, Weight: 1},
	}
	got, err := Simulate(p, requests, Config{})
	if err != nil {
		t.Fatal(err)
	}
	// Per-request satisfaction is 1 and 0, so Jain's index is (1+0)^2/(2*(1+0)).
	if got.Fairness.JainIndex != 0.5 {
		t.Fatalf("Jain fairness = %v, want 0.5", got.Fairness.JainIndex)
	}
}
