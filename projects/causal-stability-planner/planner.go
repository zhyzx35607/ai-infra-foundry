// Package planner computes conservative causal stability and tombstone reclamation decisions.
package planner

import (
	"errors"
	"fmt"
	"sort"
)

var (
	ErrMembership = errors.New("invalid membership")
	ErrVector     = errors.New("invalid version vector")
)

// Vector maps replica identifiers to monotonically increasing logical counters.
type Vector map[string]uint64

// Replica reports its current acknowledged causal context. Previous is optional and
// allows the planner to diagnose counter regression between snapshots.
type Replica struct {
	ID       string `json:"id"`
	Vector   Vector `json:"vector"`
	Previous Vector `json:"previous,omitempty"`
}

// Tombstone describes a deletion that is safe to collect only after every current
// member has acknowledged the deletion context and that context is causally closed.
type Tombstone struct {
	ID              string `json:"id"`
	DeletionContext Vector `json:"deletion_context"`
	// Acknowledgements can carry a member's durable acknowledgement independently
	// of its latest advertised vector. Missing entries remain unsafe.
	Acknowledgements map[string]Vector `json:"acknowledgements,omitempty"`
}

type Snapshot struct {
	Membership []string    `json:"membership"`
	Replicas   []Replica   `json:"replicas"`
	Tombstones []Tombstone `json:"tombstones"`
}

type Frontier struct {
	Vector      Vector   `json:"vector"`
	Complete    bool     `json:"complete"`
	Diagnostics []string `json:"diagnostics"`
}

type TombstoneDecision struct {
	ID          string   `json:"id"`
	Eligible    bool     `json:"eligible"`
	Diagnostics []string `json:"diagnostics"`
}

type Result struct {
	Frontier  Frontier            `json:"frontier"`
	Decisions []TombstoneDecision `json:"decisions"`
	Summary   Summary             `json:"summary"`
}

type Summary struct {
	Total    int `json:"total"`
	Eligible int `json:"eligible"`
	Blocked  int `json:"blocked"`
}

func validID(s string) bool { return s != "" && len(s) <= 128 }

// ValidateVector ensures vector keys belong to configured membership and are valid.
func ValidateVector(v Vector, membership []string) error {
	members := make(map[string]struct{}, len(membership))
	for _, id := range membership {
		members[id] = struct{}{}
	}
	for id := range v {
		if !validID(id) {
			return fmt.Errorf("%w: invalid component %q", ErrVector, id)
		}
		if _, ok := members[id]; !ok {
			return fmt.Errorf("%w: component %q is outside membership", ErrVector, id)
		}
	}
	return nil
}

// Compare returns -1 when a is causally before b, 1 when after, 0 when equal,
// and incomparable when each vector has a component greater than the other.
func Compare(a, b Vector, membership []string) (int, bool) {
	less, greater := false, false
	for _, id := range membership {
		if a[id] < b[id] {
			less = true
		}
		if a[id] > b[id] {
			greater = true
		}
	}
	if less && greater {
		return 0, true
	}
	if less {
		return -1, false
	}
	if greater {
		return 1, false
	}
	return 0, false
}

// Compute validates snapshot state, computes the componentwise minimum over all
// configured members, and evaluates tombstones. Any missing or suspect replica
// makes the frontier incomplete and prevents reclaim decisions.
func Compute(s Snapshot) (Result, error) {
	members := append([]string(nil), s.Membership...)
	sort.Strings(members)
	if len(members) == 0 {
		return Result{}, fmt.Errorf("%w: empty", ErrMembership)
	}
	memberSet := make(map[string]bool, len(members))
	for _, id := range members {
		if !validID(id) || memberSet[id] {
			return Result{}, fmt.Errorf("%w: invalid or duplicate member %q", ErrMembership, id)
		}
		memberSet[id] = true
	}
	replicas := make(map[string]Replica, len(s.Replicas))
	for _, r := range s.Replicas {
		if !memberSet[r.ID] {
			return Result{}, fmt.Errorf("replica %q is outside membership", r.ID)
		}
		if _, exists := replicas[r.ID]; exists {
			return Result{}, fmt.Errorf("duplicate replica %q", r.ID)
		}
		if err := ValidateVector(r.Vector, members); err != nil {
			return Result{}, fmt.Errorf("replica %s: %w", r.ID, err)
		}
		if err := ValidateVector(r.Previous, members); err != nil {
			return Result{}, fmt.Errorf("replica %s previous: %w", r.ID, err)
		}
		replicas[r.ID] = r
	}
	frontier := Frontier{Vector: make(Vector, len(members)), Complete: true, Diagnostics: []string{}}
	for _, id := range members {
		r, ok := replicas[id]
		if !ok {
			frontier.Complete = false
			frontier.Diagnostics = append(frontier.Diagnostics, "missing replica "+id)
			continue
		}
		for component := range r.Previous {
			if r.Vector[component] < r.Previous[component] {
				frontier.Complete = false
				frontier.Diagnostics = append(frontier.Diagnostics, fmt.Sprintf("replica %s regressed component %s from %d to %d", id, component, r.Previous[component], r.Vector[component]))
			}
		}
	}
	if frontier.Complete {
		for i, component := range members {
			min := replicas[members[0]].Vector[component]
			for _, id := range members[1:] {
				if replicas[id].Vector[component] < min {
					min = replicas[id].Vector[component]
				}
			}
			frontier.Vector[component] = min
			_ = i
		}
	}
	out := Result{Frontier: frontier, Decisions: make([]TombstoneDecision, 0, len(s.Tombstones))}
	seenTombstones := make(map[string]bool)
	for _, t := range s.Tombstones {
		if !validID(t.ID) || seenTombstones[t.ID] {
			return Result{}, fmt.Errorf("invalid or duplicate tombstone %q", t.ID)
		}
		seenTombstones[t.ID] = true
		if err := ValidateVector(t.DeletionContext, members); err != nil {
			return Result{}, fmt.Errorf("tombstone %s: %w", t.ID, err)
		}
		d := TombstoneDecision{ID: t.ID, Eligible: true, Diagnostics: []string{}}
		block := func(msg string) { d.Eligible = false; d.Diagnostics = append(d.Diagnostics, msg) }
		if !frontier.Complete {
			block("causal frontier is incomplete or suspect")
		}
		for _, component := range members {
			if t.DeletionContext[component] > frontier.Vector[component] {
				block("frontier does not cover deletion context component " + component)
			}
		}
		for _, id := range members {
			ack, exists := t.Acknowledgements[id]
			if !exists {
				if r, ok := replicas[id]; ok {
					ack = r.Vector
					exists = true
				}
			}
			if !exists {
				block("missing acknowledgement from " + id)
				continue
			}
			if err := ValidateVector(ack, members); err != nil {
				return Result{}, fmt.Errorf("tombstone %s acknowledgement %s: %w", t.ID, id, err)
			}
			cmp, incomparable := Compare(ack, t.DeletionContext, members)
			if incomparable {
				block("incomparable acknowledgement from " + id + " and deletion context")
			} else if cmp < 0 {
				block("stale acknowledgement from " + id)
			}
		}
		if len(d.Diagnostics) == 0 {
			d.Diagnostics = append(d.Diagnostics, "all current members acknowledge deletion context")
		}
		out.Decisions = append(out.Decisions, d)
	}
	sort.Slice(out.Decisions, func(i, j int) bool { return out.Decisions[i].ID < out.Decisions[j].ID })
	out.Summary.Total = len(out.Decisions)
	for _, d := range out.Decisions {
		if d.Eligible {
			out.Summary.Eligible++
		} else {
			out.Summary.Blocked++
		}
	}
	return out, nil
}
