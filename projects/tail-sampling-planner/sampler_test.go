package sampler

import (
	"testing"
	"time"
)

func TestPolicyCapacityAndExpiry(t *testing.T) {
	e, err := New(Limits{MaxTraces: 2, MaxSpans: 4, MaxBytes: 10000, Residence: time.Second}, Policy{KeepErrors: true, MinLatency: time.Millisecond})
	if err != nil {
		t.Fatal(err)
	}
	now := time.Unix(1, 0)
	for _, s := range []Span{{TraceID: "err", At: now, Error: true}, {TraceID: "slow", At: now, Duration: time.Millisecond}} {
		if err = e.Add(s); err != nil {
			t.Fatal(err)
		}
	}
	if d := e.Decide("err"); d.Outcome != "sampled" || d.Reason != "error" {
		t.Fatalf("error decision: %+v", d)
	}
	if d := e.Decide("slow"); d.Outcome != "sampled" || d.Reason != "latency" {
		t.Fatalf("latency decision: %+v", d)
	}
	if err = e.Add(Span{TraceID: "old", At: now}); err != nil {
		t.Fatal(err)
	}
	if err = e.Add(Span{TraceID: "new", At: now.Add(time.Millisecond)}); err != nil {
		t.Fatal(err)
	}
	if err = e.Add(Span{TraceID: "newer", At: now.Add(2 * time.Millisecond)}); err != nil {
		t.Fatal(err)
	}
	if got, _ := e.Stats(); got > 2 {
		t.Fatalf("trace bound exceeded: %d", got)
	}
	e.Expire(now.Add(2 * time.Second))
	for _, d := range e.Decisions() {
		if d.Outcome == "capacity_evicted" {
			return
		}
	}
	t.Fatal("expected capacity eviction")
}
