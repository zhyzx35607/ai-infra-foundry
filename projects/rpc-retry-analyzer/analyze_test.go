package analyzer

import "testing"

func TestBoundarySchedules(t *testing.T) {
	t.Run("zero retry budget", func(t *testing.T) {
		p := Policy{Version: ModelVersion, DeadlineNS: 100, AttemptTimeout: 80, RetryBudget: 0, Backoff: Backoff{Multiplier: 1}}
		r, err := Analyze(p)
		if err != nil {
			t.Fatal(err)
		}
		if len(r.Attempts) != 1 || r.AttemptAmplification != 1 || r.DeadlineExhausted {
			t.Fatalf("unexpected result: %+v", r)
		}
	})
	t.Run("attempt crosses deadline", func(t *testing.T) {
		p := Policy{Version: ModelVersion, DeadlineNS: 100, AttemptTimeout: 80, RetryBudget: 1, Backoff: Backoff{InitialNS: 30, MaxNS: 30, Multiplier: 1}}
		r, err := Analyze(p)
		if err != nil {
			t.Fatal(err)
		}
		if len(r.Attempts) != 1 || !r.DeadlineExhausted || r.WorstCaseCompletionNS != 80 {
			t.Fatalf("unexpected result: %+v", r)
		}
		if !hasCode(r, "IMPOSSIBLE_RETRY_BUDGET") {
			t.Fatalf("missing budget diagnostic: %+v", r.Diagnostics)
		}
	})
	t.Run("backoff cap and jitter", func(t *testing.T) {
		p := Policy{Version: ModelVersion, DeadlineNS: 200, AttemptTimeout: 10, RetryBudget: 4, Backoff: Backoff{InitialNS: 10, Multiplier: 2, MaxNS: 15, JitterFraction: 0.2}}
		r, err := Analyze(p)
		if err != nil {
			t.Fatal(err)
		}
		want := []int64{0, 12, 18, 18, 18}
		if len(r.Attempts) != len(want) {
			t.Fatalf("got %d attempts", len(r.Attempts))
		}
		for i, delay := range want {
			if r.Attempts[i].BackoffBeforeNS != delay {
				t.Fatalf("attempt %d delay = %d, want %d", i+1, r.Attempts[i].BackoffBeforeNS, delay)
			}
		}
	})
}

func hasCode(r Result, code string) bool {
	for _, diagnostic := range r.Diagnostics {
		if diagnostic.Code == code {
			return true
		}
	}
	return false
}
