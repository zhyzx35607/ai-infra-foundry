// Package simulator models deterministic admission through hierarchical token buckets.
package simulator

import (
	"errors"
	"fmt"
	"math"
	"sort"
)

// Bucket defines a token bucket. RefillRate is measured in tokens per second.
type Bucket struct {
	ID         string `json:"id"`
	Parent     string `json:"parent,omitempty"`
	Capacity   int64  `json:"capacity"`
	RefillRate int64  `json:"refill_rate"`
}

// Policy is a set of buckets; parent relationships form a forest.
type Policy struct {
	Buckets []Bucket `json:"buckets"`
}

// Request costs are charged to every named bucket and its ancestors.
type Request struct {
	ID     string `json:"id"`
	At     int64  `json:"at"` // nanoseconds from simulation start
	Bucket string `json:"bucket"`
	Cost   int64  `json:"cost"`
	Weight int64  `json:"weight,omitempty"`
}

type Outcome struct {
	ID          string `json:"id"`
	RequestedAt int64  `json:"requested_at"`
	AdmittedAt  int64  `json:"admitted_at,omitempty"`
	Status      string `json:"status"`
	Delay       int64  `json:"delay"`
	Cost        int64  `json:"cost"`
	Weight      int64  `json:"weight"`
}

type BucketSummary struct {
	ID          string  `json:"id"`
	Capacity    int64   `json:"capacity"`
	RefillRate  int64   `json:"refill_rate"`
	Refilled    int64   `json:"refilled"`
	Consumed    int64   `json:"consumed"`
	Utilization float64 `json:"utilization"`
	FinalTokens int64   `json:"final_tokens"`
}

type Fairness struct {
	JainIndex float64 `json:"jain_index"`
	ByWeight  float64 `json:"weighted_service_ratio"`
}
type Result struct {
	Outcomes []Outcome       `json:"outcomes"`
	Buckets  []BucketSummary `json:"buckets"`
	Fairness Fairness        `json:"fairness"`
	Events   int             `json:"events"`
}

type Config struct{ MaxEvents int }

var ErrInvalidPolicy = errors.New("invalid policy")
var ErrEventLimit = errors.New("event processing limit exceeded")

type bucketState struct {
	spec      Bucket
	tokens    int64
	remainder int64
	last      int64
	consumed  int64
	refilled  int64
}

func validate(p Policy) (map[string]*bucketState, error) {
	states := make(map[string]*bucketState, len(p.Buckets))
	for _, b := range p.Buckets {
		if b.ID == "" || b.Capacity <= 0 || b.RefillRate < 0 || b.RefillRate > (math.MaxInt64-1_000_000_000)/1_000_000_000 {
			return nil, fmt.Errorf("%w: bucket %q has invalid id, capacity, or refill rate", ErrInvalidPolicy, b.ID)
		}
		if _, exists := states[b.ID]; exists {
			return nil, fmt.Errorf("%w: duplicate bucket %q", ErrInvalidPolicy, b.ID)
		}
		states[b.ID] = &bucketState{spec: b, tokens: b.Capacity}
	}
	for _, b := range p.Buckets {
		if b.Parent != "" {
			if _, ok := states[b.Parent]; !ok {
				return nil, fmt.Errorf("%w: bucket %q has missing parent", ErrInvalidPolicy, b.ID)
			}
		}
	}
	for id := range states {
		seen := map[string]bool{}
		cur := id
		for cur != "" {
			if seen[cur] {
				return nil, fmt.Errorf("%w: hierarchy cycle at %q", ErrInvalidPolicy, cur)
			}
			seen[cur] = true
			cur = states[cur].spec.Parent
		}
	}
	return states, nil
}

func refill(s *bucketState, at int64) error {
	if at < s.last {
		return fmt.Errorf("time moved backwards for bucket %q", s.spec.ID)
	}
	delta := at - s.last
	if s.tokens >= s.spec.Capacity {
		s.tokens = s.spec.Capacity
		s.remainder = 0
		s.last = at
		return nil
	}
	// Split multiplication to keep the exact fractional-token remainder safely bounded.
	whole := delta / 1_000_000_000
	part := delta % 1_000_000_000
	if whole > 0 && s.spec.RefillRate > math.MaxInt64/whole {
		return fmt.Errorf("refill overflow")
	}
	added := whole * s.spec.RefillRate
	fraction := part*s.spec.RefillRate + s.remainder
	added += fraction / 1_000_000_000
	s.remainder = fraction % 1_000_000_000
	room := s.spec.Capacity - s.tokens
	if added >= room {
		s.refilled += room
		s.tokens = s.spec.Capacity
		s.remainder = 0
	} else {
		s.refilled += added
		s.tokens += added
	}
	s.last = at
	return nil
}

func chain(states map[string]*bucketState, id string) []string {
	var out []string
	for id != "" {
		out = append(out, id)
		id = states[id].spec.Parent
	}
	return out
}

// Simulate processes requests in timestamp then input-order tie-break order. A request
// waits until all buckets in its hierarchy can pay its cost. Requests larger than any
// bucket capacity are rejected immediately because waiting cannot make them feasible.
func Simulate(p Policy, requests []Request, cfg Config) (Result, error) {
	states, err := validate(p)
	if err != nil {
		return Result{}, err
	}
	if cfg.MaxEvents <= 0 {
		cfg.MaxEvents = 1_000_000
	}
	type indexed struct {
		Request
		index int
	}
	ordered := make([]indexed, len(requests))
	for i, r := range requests {
		if r.ID == "" || r.Cost <= 0 || r.At < 0 || r.Weight < 0 {
			return Result{}, fmt.Errorf("invalid request at input index %d", i)
		}
		if _, ok := states[r.Bucket]; !ok {
			return Result{}, fmt.Errorf("request %q names unknown bucket", r.ID)
		}
		if r.Weight == 0 {
			r.Weight = 1
		}
		ordered[i] = indexed{r, i}
	}
	sort.SliceStable(ordered, func(i, j int) bool {
		if ordered[i].At == ordered[j].At {
			return ordered[i].index < ordered[j].index
		}
		return ordered[i].At < ordered[j].At
	})
	result := Result{Outcomes: make([]Outcome, 0, len(requests))}
	delivered := make(map[string]int64, len(requests))
	now := int64(0)
	for _, item := range ordered {
		if result.Events >= cfg.MaxEvents {
			return Result{}, ErrEventLimit
		}
		result.Events++
		r := item.Request
		ids := chain(states, r.Bucket)
		impossible := false
		for _, id := range ids {
			if r.Cost > states[id].spec.Capacity {
				impossible = true
			}
		}
		if impossible {
			result.Outcomes = append(result.Outcomes, Outcome{ID: r.ID, RequestedAt: r.At, Status: "rejected", Cost: r.Cost, Weight: r.Weight})
			continue
		}
		at := r.At
		if at < now {
			at = now
		}
		for attempts := 0; ; attempts++ {
			if result.Events >= cfg.MaxEvents {
				return Result{}, ErrEventLimit
			}
			result.Events++
			wait := int64(0)
			for _, id := range ids {
				s := states[id]
				if err := refill(s, at); err != nil {
					return Result{}, err
				}
				if s.tokens < r.Cost {
					missing := r.Cost - s.tokens
					rate := s.spec.RefillRate
					if rate == 0 {
						wait = math.MaxInt64
						break
					}
					need := missing*1_000_000_000 - s.remainder
					w := need / rate
					if need%rate != 0 {
						w++
					}
					if w > wait {
						wait = w
					}
				}
			}
			if wait == 0 {
				break
			}
			if wait == math.MaxInt64 || at > math.MaxInt64-wait {
				result.Outcomes = append(result.Outcomes, Outcome{ID: r.ID, RequestedAt: r.At, Status: "rejected", Cost: r.Cost, Weight: r.Weight})
				at = -1
				break
			}
			at += wait
			if attempts >= cfg.MaxEvents {
				return Result{}, ErrEventLimit
			}
		}
		if at < 0 {
			continue
		}
		for _, id := range ids {
			s := states[id]
			if err := refill(s, at); err != nil {
				return Result{}, err
			}
			s.tokens -= r.Cost
			s.consumed += r.Cost
		}
		now = at
		status := "admitted"
		if at > r.At {
			status = "delayed"
		}
		result.Outcomes = append(result.Outcomes, Outcome{ID: r.ID, RequestedAt: r.At, AdmittedAt: at, Status: status, Delay: at - r.At, Cost: r.Cost, Weight: r.Weight})
		delivered[r.ID] = r.Cost
	}
	ids := make([]string, 0, len(states))
	for id := range states {
		ids = append(ids, id)
	}
	sort.Strings(ids)
	for _, id := range ids {
		s := states[id]
		result.Buckets = append(result.Buckets, BucketSummary{ID: id, Capacity: s.spec.Capacity, RefillRate: s.spec.RefillRate, Refilled: s.refilled, Consumed: s.consumed, Utilization: float64(s.consumed) / float64(s.spec.Capacity), FinalTokens: s.tokens})
	}
	var sum, squares, weighted float64
	for _, item := range ordered {
		r := item.Request
		if r.Weight == 0 {
			r.Weight = 1
		}
		ratio := float64(delivered[r.ID]) / (float64(r.Cost) * float64(r.Weight))
		sum += ratio
		squares += ratio * ratio
		weighted += ratio * float64(r.Weight)
	}
	if len(ordered) > 0 && squares > 0 {
		result.Fairness.JainIndex = sum * sum / (float64(len(ordered)) * squares)
		result.Fairness.ByWeight = weighted / float64(len(ordered))
	}
	return result, nil
}
