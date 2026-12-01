package planner

import (
	"bytes"
	"encoding/json"
	"strings"
	"testing"
)

func TestPoliciesAreDeterministicAndRespectBudgets(t *testing.T) {
	w := Workload{Version: WorkloadVersion, Requests: []Request{
		{ID: "a", Arrival: 0, PromptTokens: 40, DecodeTokens: 10, Deadline: 200},
		{ID: "b", Arrival: 1, PromptTokens: 40, DecodeTokens: 20, Deadline: 40},
		{ID: "c", Arrival: 1, PromptTokens: 80, DecodeTokens: 10, Deadline: 200},
		{ID: "too-large", Arrival: 2, PromptTokens: 101, DecodeTokens: 0, Deadline: 300},
	}}
	for _, policy := range []Policy{FIFO, DeadlineAware} {
		cfg := Config{TokenBudget: 100, SequenceBudget: 2, BatchWaitMS: 5, Policy: policy}
		first, err := Simulate(w, cfg)
		if err != nil {
			t.Fatal(err)
		}
		second, err := Simulate(w, cfg)
		if err != nil {
			t.Fatal(err)
		}
		a, _ := json.Marshal(first)
		b, _ := json.Marshal(second)
		if !bytes.Equal(a, b) {
			t.Fatalf("%s summary changed across replay", policy)
		}
		if first.Admitted+first.Rejected != first.Requests {
			t.Fatalf("outcome accounting mismatch: %+v", first)
		}
		if first.Deferred == 0 || len(first.Deferrals) != first.Deferred {
			t.Fatalf("deferral outcomes missing: %+v", first)
		}
		for _, batch := range first.Batches {
			if batch.ReservedTokens > cfg.TokenBudget || len(batch.Requests) > cfg.SequenceBudget {
				t.Fatalf("budget exceeded: %+v", batch)
			}
		}
		if first.Rejected != 1 || first.Decisions[len(first.Decisions)-1].Outcome != Rejected {
			t.Fatalf("oversized request was not rejected: %+v", first.Decisions)
		}
	}
}

func TestReadJSONLBoundsAndValidatesEvents(t *testing.T) {
	input := "{\"version\":1}\n{\"id\":\"r\",\"arrival_ms\":0,\"prompt_tokens\":3,\"decode_tokens_estimate\":2,\"deadline_ms\":9}\n"
	w, err := ReadJSONL(strings.NewReader(input), 1024, 1)
	if err != nil || len(w.Requests) != 1 {
		t.Fatalf("valid workload: %v %+v", err, w)
	}
	if _, err = ReadJSONL(strings.NewReader(input), 1024, 0); err == nil {
		t.Fatal("expected invalid event limit")
	}
	if _, err = ReadJSONL(strings.NewReader(input), 16, 2); err == nil {
		t.Fatal("expected oversized line rejection")
	}
	if _, err = ReadJSONL(strings.NewReader("{\"version\":2}\n"), 1024, 1); err == nil {
		t.Fatal("expected version rejection")
	}
}
