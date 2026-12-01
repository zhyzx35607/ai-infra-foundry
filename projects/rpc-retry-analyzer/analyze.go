package analyzer

import (
	"math"
)

// Analyze returns a deterministic maximum-jitter schedule. Every retry is assumed to
// follow a timed-out attempt, which bounds the worst-case schedule conservatively.
func Analyze(p Policy) (Result, error) {
	if err := p.Validate(); err != nil {
		return Result{}, err
	}
	r := Result{Version: ModelVersion, Name: p.Name, Attempts: make([]Attempt, 0), Diagnostics: make([]Diagnostic, 0)}
	start := int64(0)
	backoff := int64(0)
	for number := 1; number <= p.RetryBudget+1; number++ {
		if start >= p.DeadlineNS {
			break
		}
		remaining := p.DeadlineNS - start
		duration := p.AttemptTimeout
		if duration > remaining {
			duration = remaining
		}
		end := start + duration
		fits := duration == p.AttemptTimeout
		r.Attempts = append(r.Attempts, Attempt{Number: number, StartNS: start, EndNS: end, TimeoutNS: duration, BackoffBeforeNS: backoff, FitsDeadline: fits})
		r.WorstCaseCompletionNS = end
		if !fits {
			r.DeadlineExhausted = true
			break
		}
		if number <= p.RetryBudget {
			backoff = maximumBackoff(p.Backoff, number)
			if backoff >= p.DeadlineNS-end {
				// There is no room to start the next attempt. Keep the observed backoff
				// in the schedule and report exhaustion at the deadline boundary.
				start = p.DeadlineNS
			} else {
				start = end + backoff
			}
		}
	}
	r.AttemptAmplification = float64(len(r.Attempts))
	if r.AttemptAmplification > 1 {
		r.Diagnostics = append(r.Diagnostics, Diagnostic{Code: "RETRY_AMPLIFICATION", Message: "policy permits multiple attempts and amplifies one logical request"})
	}
	if r.DeadlineExhausted || len(r.Attempts) < p.RetryBudget+1 {
		r.DeadlineExhausted = true
		r.Diagnostics = append(r.Diagnostics, Diagnostic{Code: "DEADLINE_EXHAUSTION", Message: "configured retry schedule cannot complete all permitted attempts within the deadline"})
	}
	if p.RetryBudget > 0 && (len(r.Attempts) < p.RetryBudget+1 || r.DeadlineExhausted) {
		r.Diagnostics = append(r.Diagnostics, Diagnostic{Code: "IMPOSSIBLE_RETRY_BUDGET", Message: "deadline permits fewer attempts than the configured retry budget"})
	}
	return r, nil
}

func maximumBackoff(b Backoff, retryNumber int) int64 {
	if b.InitialNS == 0 {
		return 0
	}
	value := float64(b.InitialNS)
	for i := 1; i < retryNumber; i++ {
		value *= b.Multiplier
		if value >= float64(b.MaxNS) {
			value = float64(b.MaxNS)
			break
		}
	}
	value = math.Min(value, float64(b.MaxNS)) * (1 + b.JitterFraction)
	if value >= float64(math.MaxInt64) {
		return math.MaxInt64
	}
	whole := int64(math.Ceil(value))
	return whole
}
