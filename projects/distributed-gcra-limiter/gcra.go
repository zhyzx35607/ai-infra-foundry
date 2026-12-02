// Package gcra implements a deterministic, timestamp-driven GCRA limiter.
package gcra

import (
	"errors"
	"math"
	"math/bits"
	"time"
)

const nanosPerSecond int64 = 1_000_000_000

var (
	ErrInvalidPolicy = errors.New("invalid GCRA policy")
	ErrInvalidCost   = errors.New("cost must be positive and no greater than burst")
)

// Policy defines a token rate and the maximum number of tokens admitted in a
// burst. RatePerSecond is limited to nanosecond clock resolution.
type Policy struct {
	RatePerSecond int64 `json:"rate_per_second"`
	Burst         int64 `json:"burst"`
}

// State stores the theoretical arrival time as Unix nanoseconds. TAT == 0 is
// the empty-state sentinel, so a request at Unix epoch zero is also supported.
type State struct {
	TAT int64 `json:"tat_unix_nano"`
}

// Decision is the result of applying a request to a state. A denied request
// leaves State unchanged. RetryAfter is zero when the request is allowed.
type Decision struct {
	Allowed    bool          `json:"allowed"`
	RetryAfter time.Duration `json:"retry_after"`
	State      State         `json:"state"`
}

// Evaluate computes one GCRA transition without mutating its inputs. Time is
// supplied explicitly so replay results are deterministic.
func Evaluate(policy Policy, state State, now time.Time, cost int64) (Decision, error) {
	if policy.RatePerSecond <= 0 || policy.RatePerSecond > nanosPerSecond || policy.Burst <= 0 {
		return Decision{}, ErrInvalidPolicy
	}
	if cost <= 0 || cost > policy.Burst {
		return Decision{}, ErrInvalidCost
	}

	// Ceiling division preserves the configured minimum spacing at the
	// nanosecond resolution available to State.
	interval := nanosPerSecond / policy.RatePerSecond
	if nanosPerSecond%policy.RatePerSecond != 0 {
		interval++
	}
	tolerance, ok := mulNonnegative(interval, policy.Burst-1)
	if !ok {
		return Decision{}, ErrInvalidPolicy
	}
	increment, ok := mulNonnegative(interval, cost)
	if !ok {
		return Decision{}, ErrInvalidPolicy
	}

	nowNanos := now.UnixNano()
	oldTAT := state.TAT
	if oldTAT == 0 {
		oldTAT = nowNanos
	}
	allowAt := saturatingSub(oldTAT, tolerance)
	if nowNanos < allowAt {
		wait := saturatingSub(allowAt, nowNanos)
		return Decision{Allowed: false, RetryAfter: time.Duration(wait), State: state}, nil
	}

	base := oldTAT
	if nowNanos > base {
		base = nowNanos
	}
	newTAT, ok := addNonnegative(base, increment)
	if !ok {
		return Decision{}, ErrInvalidPolicy
	}
	return Decision{Allowed: true, State: State{TAT: newTAT}}, nil
}

func mulNonnegative(a, b int64) (int64, bool) {
	hi, lo := bits.Mul64(uint64(a), uint64(b))
	if hi != 0 || lo > math.MaxInt64 {
		return 0, false
	}
	return int64(lo), true
}

func addNonnegative(a, b int64) (int64, bool) {
	if b > 0 && a > math.MaxInt64-b {
		return 0, false
	}
	if b < 0 && a < math.MinInt64-b {
		return 0, false
	}
	return a + b, true
}

func saturatingSub(a, b int64) int64 {
	if b > 0 && a < math.MinInt64+b {
		return math.MinInt64
	}
	if b < 0 && a > math.MaxInt64+b {
		return math.MaxInt64
	}
	return a - b
}
