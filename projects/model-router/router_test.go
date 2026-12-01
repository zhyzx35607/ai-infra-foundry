package router

import (
	"testing"
	"time"
)

func fixture(t *testing.T) *Router {
	t.Helper()
	providers := []Provider{
		{Name: "cheap", Capabilities: Capabilities{ContextTokens: 8192, Inputs: []Modality{Text}, Outputs: []Modality{Text}, JSON: true}, InputPricePerMTok: 1, OutputPricePerMTok: 2, Latency: 100 * time.Millisecond},
		{Name: "fast", Capabilities: Capabilities{ContextTokens: 8192, Inputs: []Modality{Text, Image}, Outputs: []Modality{Text}, JSON: true, Tools: true}, InputPricePerMTok: 4, OutputPricePerMTok: 8, Latency: 40 * time.Millisecond},
		{Name: "limited", Capabilities: Capabilities{ContextTokens: 100, Inputs: []Modality{Text}, Outputs: []Modality{Text}}, InputPricePerMTok: 0, Latency: 5 * time.Millisecond},
		{Name: "short-output", Capabilities: Capabilities{ContextTokens: 8192, MaxOutputTokens: 50, Inputs: []Modality{Text}, Outputs: []Modality{Text}}, InputPricePerMTok: 0, Latency: 10 * time.Millisecond},
	}
	r, err := New(providers, Policy{CostWeight: .7, LatencyWeight: .3, FailureThreshold: 2, BreakerCooldown: time.Second, MaxAttempts: 3})
	if err != nil {
		t.Fatal(err)
	}
	return r
}

func TestPlanFiltersCapabilitiesAndBoundsFallback(t *testing.T) {
	r := fixture(t)
	q := Request{ID: "vision", InputTokens: 500, MaxOutputTokens: 100, Input: []Modality{Text, Image}, Output: []Modality{Text}, JSON: true, MaxCost: 0.01, Deadline: 120 * time.Millisecond}
	d := r.Plan(q, 0)
	if d.Selected != "fast" {
		t.Fatalf("selected %q, rejected=%v", d.Selected, d.Rejected)
	}
	if d.Rejected["cheap"] != "input modality unsupported: image" || d.Rejected["limited"] != "context limit exceeded" {
		t.Fatalf("unexpected deterministic filtering: %#v", d.Rejected)
	}
	if d.Rejected["short-output"] != "output token limit exceeded" {
		t.Fatalf("output-token capability was not enforced: %#v", d.Rejected)
	}
	q.Input = []Modality{Text}
	d = r.Plan(q, 0)
	var budget time.Duration
	for _, a := range d.Attempts {
		budget += a.Timeout
	}
	if budget > q.Deadline {
		t.Fatalf("attempt timeouts %s exceed deadline %s", budget, q.Deadline)
	}
	if len(d.Attempts) < 2 || d.Attempts[1].FallbackCause != "previous attempt failed" {
		t.Fatalf("unexpected fallback plan: %#v", d.Attempts)
	}
}

func TestBreakerAvoidsUnhealthyAndReopensAfterCooldown(t *testing.T) {
	r := fixture(t)
	for i := 0; i < 2; i++ {
		if err := r.ApplyEvent(EndpointEvent{At: time.Duration(i) * time.Millisecond, Provider: "fast", Success: false}); err != nil {
			t.Fatal(err)
		}
	}
	q := Request{InputTokens: 100, MaxOutputTokens: 20, Input: []Modality{Text}, Output: []Modality{Text}, JSON: true, Deadline: time.Second}
	d := r.Plan(q, 2*time.Millisecond)
	if d.Selected != "cheap" {
		t.Fatalf("unhealthy fast provider selected: %q", d.Selected)
	}
	if got := d.Rejected["fast"]; got != "circuit open until 1001ms" {
		t.Fatalf("unexpected breaker explanation: %q", got)
	}
	d = r.Plan(q, 2*time.Second)
	if d.Selected == "" {
		t.Fatalf("provider should recover after cooldown: %#v", d)
	}
}

func TestLatencyEstimateUsesEWMA(t *testing.T) {
	r := fixture(t)
	if err := r.ApplyEvent(EndpointEvent{At: time.Second, Provider: "fast", Success: true, Latency: 200 * time.Millisecond}); err != nil {
		t.Fatal(err)
	}
	q := Request{InputTokens: 1, MaxOutputTokens: 1, Input: []Modality{Text}, Output: []Modality{Text}, Deadline: time.Second}
	d := r.Plan(q, 2*time.Second)
	for _, c := range d.Candidates {
		if c.Provider == "fast" && c.Latency != 80*time.Millisecond {
			t.Fatalf("EWMA latency=%s", c.Latency)
		}
	}
}

func TestOutOfOrderObservationCannotResetBreaker(t *testing.T) {
	r := fixture(t)
	for _, at := range []time.Duration{time.Second, 2 * time.Second} {
		if err := r.ApplyEvent(EndpointEvent{At: at, Provider: "fast", Success: false}); err != nil {
			t.Fatal(err)
		}
	}
	if err := r.ApplyEvent(EndpointEvent{At: time.Second, Provider: "fast", Success: true}); err == nil {
		t.Fatal("accepted stale success observation")
	}
	q := Request{ID: "fresh", InputTokens: 1, MaxOutputTokens: 1, Input: []Modality{Text}, Output: []Modality{Text}, Deadline: time.Second}
	if got := r.Plan(q, 2500*time.Millisecond).Rejected["fast"]; got == "" {
		t.Fatal("stale success reset the provider circuit")
	}
}
