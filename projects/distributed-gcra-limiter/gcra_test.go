package gcra

import (
	"math"
	"testing"
	"time"
)

func TestEvaluateBurstBoundaryAndRetry(t *testing.T) {
	policy := Policy{RatePerSecond: 2, Burst: 2}
	now := time.Unix(100, 0)
	first, err := Evaluate(policy, State{}, now, 1)
	if err != nil || !first.Allowed {
		t.Fatalf("first request = %+v, %v", first, err)
	}
	second, err := Evaluate(policy, first.State, now, 1)
	if err != nil || !second.Allowed {
		t.Fatalf("burst-boundary request = %+v, %v", second, err)
	}
	denied, err := Evaluate(policy, second.State, now, 1)
	if err != nil || denied.Allowed || denied.RetryAfter != 500*time.Millisecond {
		t.Fatalf("over-burst request = %+v, %v", denied, err)
	}
	if denied.State != second.State {
		t.Fatalf("denial changed state: got %+v want %+v", denied.State, second.State)
	}
	boundary, err := Evaluate(policy, second.State, now.Add(500*time.Millisecond), 1)
	if err != nil || !boundary.Allowed {
		t.Fatalf("exact retry boundary = %+v, %v", boundary, err)
	}
}

func TestEvaluateRejectsArithmeticOverflow(t *testing.T) {
	policy := Policy{RatePerSecond: 1, Burst: math.MaxInt64}
	if _, err := Evaluate(policy, State{}, time.Unix(1, 0), 1); err == nil {
		t.Fatal("expected burst tolerance overflow to fail")
	}
	policy = Policy{RatePerSecond: 1, Burst: 1}
	if _, err := Evaluate(policy, State{TAT: math.MaxInt64}, time.Unix(0, math.MaxInt64), 1); err == nil {
		t.Fatal("expected theoretical arrival overflow to fail")
	}
}
