package analyzer

import (
	"bytes"
	"encoding/json"
	"os"
	"testing"
)

func TestSyntheticAccountingAndStableJSON(t *testing.T) {
	f, err := os.Open("fixtures/synthetic.jsonl")
	if err != nil {
		t.Fatal(err)
	}
	defer f.Close()
	events, ds, err := ReadEvents(f)
	if err != nil {
		t.Fatal(err)
	}
	r := Analyze(events, ds)
	if r.DurationNS != 15 {
		t.Fatalf("duration %d", r.DurationNS)
	}
	if r.Attribution.RunnableDelayNS != 8 || r.Attribution.ExecutionNS != 10 || r.Attribution.BlockingNS != 4 || r.Attribution.WakeupDelayNS != 2 {
		t.Fatalf("attribution: %+v", r.Attribution)
	}
	if len(r.Diagnostics) != 1 || r.Diagnostics[0].Code != "unexpected_wake" {
		t.Fatalf("diagnostics: %+v", r.Diagnostics)
	}
	a, _ := json.Marshal(r)
	b, _ := json.Marshal(Analyze(events, ds))
	if !bytes.Equal(a, b) {
		t.Fatal("JSON output not stable")
	}
}
func TestTruncatedAndMalformedInput(t *testing.T) {
	events, ds, err := ReadEvents(bytes.NewBufferString("{\"format\":\"go-scheduler-trace\",\"version\":\"1\"}\n{bad}\n{\"time_ns\":0,\"goroutine\":9,\"type\":\"create\"}\n"))
	if err != nil {
		t.Fatal(err)
	}
	r := Analyze(events, ds)
	if len(r.Diagnostics) != 2 || r.Diagnostics[0].Code != "malformed_event" || r.Diagnostics[1].Code != "truncated_sequence" {
		t.Fatalf("diagnostics: %+v", r.Diagnostics)
	}
	if len(r.Goroutines) != 1 || len(r.Goroutines[0].Intervals) != 1 || !r.Goroutines[0].Intervals[0].Truncated {
		t.Fatalf("truncation: %+v", r.Goroutines)
	}
}
