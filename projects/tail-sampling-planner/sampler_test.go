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

func TestFinalizeDecidesBufferedTracesInStableOrder(t *testing.T) {
	e, err := New(Limits{MaxTraces: 4, MaxSpans: 4, MaxBytes: 10000, Residence: time.Hour}, Policy{KeepErrors: true})
	if err != nil {
		t.Fatal(err)
	}
	now := time.Unix(1, 0)
	for _, id := range []string{"z", "a"} {
		if err := e.Add(Span{TraceID: id, At: now, Error: id == "z"}); err != nil {
			t.Fatal(err)
		}
	}
	got := e.Finalize()
	if len(got) != 2 || got[0].TraceID != "a" || got[1].TraceID != "z" {
		t.Fatalf("finalized decisions: %+v", got)
	}
	if got[0].Outcome != "dropped" || got[1].Reason != "error" {
		t.Fatalf("policy decisions: %+v", got)
	}
	if traces, bytes := e.Stats(); traces != 0 || bytes != 0 {
		t.Fatalf("buffer after finalize: traces=%d bytes=%d", traces, bytes)
	}
}
