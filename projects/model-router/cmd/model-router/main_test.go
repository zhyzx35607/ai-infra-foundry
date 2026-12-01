package main

import (
	"bytes"
	"encoding/json"
	"os"
	"testing"
	"time"
)

func TestSyntheticTraceIsDeterministicAndDeadlineBounded(t *testing.T) {
	trace, err := os.ReadFile("../../testdata/synthetic-trace.json")
	if err != nil {
		t.Fatal(err)
	}
	var first, second bytes.Buffer
	if err := runReader(bytes.NewReader(trace), &first); err != nil {
		t.Fatal(err)
	}
	if err := runReader(bytes.NewReader(trace), &second); err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(first.Bytes(), second.Bytes()) {
		t.Fatal("trace replay was not deterministic")
	}
	var got report
	if err := json.Unmarshal(first.Bytes(), &got); err != nil {
		t.Fatal(err)
	}
	if got.Requests != 4 || got.Selected != 4 || got.EstimatedCost <= 0 || got.EstimatedLatency <= 0 {
		t.Fatalf("invalid aggregate metrics: %#v", got)
	}
	if got.Results[0].Decision.Selected != "economy" {
		t.Fatalf("unexpected first selection: %q", got.Results[0].Decision.Selected)
	}
	if got.Results[1].Decision.Rejected["economy"] == "" {
		t.Fatal("open breaker provider was not explained/rejected")
	}
	var bounded int64
	for _, a := range got.Results[3].Decision.Attempts {
		bounded += int64(a.Timeout / time.Millisecond)
	}
	if bounded > 80 {
		t.Fatalf("fallback plan consumes %dms beyond 80ms request budget", bounded)
	}
}

func TestReplayRejectsOutOfOrderTimestamps(t *testing.T) {
	input := `{"providers":[{"name":"p","capabilities":{"context_tokens":10,"inputs":["text"],"outputs":["text"]},"latency_ms":1}],"policy":{"cost_weight":1,"latency_weight":0},"steps":[{"at_ms":2,"request":{"id":"a","input_tokens":1,"max_output_tokens":1,"input":["text"],"output":["text"],"deadline_ms":5}},{"at_ms":1,"request":{"id":"b","input_tokens":1,"max_output_tokens":1,"input":["text"],"output":["text"],"deadline_ms":5}}]}`
	if err := runReader(bytes.NewBufferString(input), &bytes.Buffer{}); err == nil {
		t.Fatal("accepted out-of-order trace")
	}
}
