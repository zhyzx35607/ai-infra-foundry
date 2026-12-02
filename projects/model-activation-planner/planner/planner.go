// Package planner estimates activation storage and searches deterministic
// activation-checkpoint plans. It is hardware independent: callers supply the
// usable memory budget and precision widths.
package planner

import (
	"errors"
	"fmt"
	"math"
)

const (
	MaxLayers       = 4096
	MaxDimensions   = 8
	MaxDimension    = uint64(1 << 40)
	MaxMicrobatch   = uint64(1 << 20)
	MaxPrecisionBit = uint32(512)
)

type Layer struct {
	Name       string   `json:"name"`
	Shape      []uint64 `json:"shape"`
	Precision  uint32   `json:"precision_bits"`
	Checkpoint bool     `json:"checkpoint,omitempty"`
}

type Model struct {
	Microbatch uint64  `json:"microbatch"`
	Layers     []Layer `json:"layers"`
}

type Estimate struct {
	ActivationBytes uint64   `json:"activation_bytes"`
	LayerBytes      []uint64 `json:"layer_bytes"`
	CheckpointBytes uint64   `json:"checkpoint_bytes"`
}

type PlanRequest struct {
	MemoryBudgetBytes uint64 `json:"memory_budget_bytes"`
	DefaultPrecision  uint32 `json:"default_precision_bits,omitempty"`
}

type PlanResult struct {
	Feasible                  bool     `json:"feasible"`
	PeakActivationBytes       uint64   `json:"peak_activation_bytes"`
	MemoryBudgetBytes         uint64   `json:"memory_budget_bytes"`
	CheckpointBoundaries      []int    `json:"checkpoint_boundaries"`
	CheckpointLayerNames      []string `json:"checkpoint_layer_names"`
	RecomputationOverhead     float64  `json:"recomputation_overhead_fraction"`
	RecomputedLayerExecutions uint64   `json:"recomputed_layer_executions"`
	Explanation               string   `json:"explanation"`
}

var ErrInvalid = errors.New("invalid model")

func mul(a, b uint64) (uint64, error) {
	if a != 0 && b > math.MaxUint64/a {
		return 0, fmt.Errorf("arithmetic overflow")
	}
	return a * b, nil
}

func add(a, b uint64) (uint64, error) {
	if b > math.MaxUint64-a {
		return 0, fmt.Errorf("arithmetic overflow")
	}
	return a + b, nil
}

func validate(m Model, defaultBits uint32) ([]uint64, error) {
	if m.Microbatch == 0 || m.Microbatch > MaxMicrobatch {
		return nil, fmt.Errorf("%w: microbatch must be 1..%d", ErrInvalid, MaxMicrobatch)
	}
	if len(m.Layers) == 0 || len(m.Layers) > MaxLayers {
		return nil, fmt.Errorf("%w: layers must be 1..%d", ErrInvalid, MaxLayers)
	}
	if defaultBits > MaxPrecisionBit {
		return nil, fmt.Errorf("%w: default precision exceeds %d bits", ErrInvalid, MaxPrecisionBit)
	}
	out := make([]uint64, len(m.Layers))
	for i, l := range m.Layers {
		if l.Name == "" {
			return nil, fmt.Errorf("%w: layer %d has empty name", ErrInvalid, i)
		}
		if len(l.Shape) == 0 || len(l.Shape) > MaxDimensions {
			return nil, fmt.Errorf("%w: layer %q dimensions must be 1..%d", ErrInvalid, l.Name, MaxDimensions)
		}
		bits := l.Precision
		if bits == 0 {
			bits = defaultBits
		}
		if bits == 0 || bits > MaxPrecisionBit {
			return nil, fmt.Errorf("%w: layer %q precision must be 1..%d bits", ErrInvalid, l.Name, MaxPrecisionBit)
		}
		n := m.Microbatch
		for _, d := range l.Shape {
			if d == 0 || d > MaxDimension {
				return nil, fmt.Errorf("%w: layer %q dimensions must be 1..%d", ErrInvalid, l.Name, MaxDimension)
			}
			var err error
			n, err = mul(n, d)
			if err != nil {
				return nil, fmt.Errorf("layer %q element count: %w", l.Name, err)
			}
		}
		whole, err := mul(n/8, uint64(bits))
		if err != nil {
			return nil, fmt.Errorf("layer %q byte size: %w", l.Name, err)
		}
		remainder := (n % 8) * uint64(bits)
		extra := remainder / 8
		if remainder%8 != 0 {
			extra++
		}
		out[i], err = add(whole, extra)
		if err != nil {
			return nil, fmt.Errorf("layer %q byte size: %w", l.Name, err)
		}
	}
	return out, nil
}

func EstimateActivations(m Model, defaultBits uint32) (Estimate, error) {
	sizes, err := validate(m, defaultBits)
	if err != nil {
		return Estimate{}, err
	}
	var total, checkpoints uint64
	for i, l := range m.Layers {
		total, err = add(total, sizes[i])
		if err != nil {
			return Estimate{}, fmt.Errorf("activation total: %w", err)
		}
		if l.Checkpoint {
			checkpoints, err = add(checkpoints, sizes[i])
			if err != nil {
				return Estimate{}, fmt.Errorf("checkpoint total: %w", err)
			}
		}
	}
	return Estimate{ActivationBytes: total, LayerBytes: sizes, CheckpointBytes: checkpoints}, nil
}

type candidate struct {
	peak, recompute uint64
	boundaries      []int
}
type planState struct {
	retained, recompute, peak uint64
	b                         []int
}

// Plan enumerates boundary subsets exactly up to MaxLayers using dynamic
// programming over intervals. At each checkpointed segment, all layer outputs
// in that segment are retained; intermediate layers are replayed in backward.
func Plan(m Model, req PlanRequest) (PlanResult, error) {
	sizes, err := validate(m, req.DefaultPrecision)
	if err != nil {
		return PlanResult{}, err
	}
	n := len(sizes)
	// A plan retains checkpoints and the activations within the current segment.
	// For a chosen interval [start,end), estimate its peak as retained prior
	// boundaries plus the sum of the interval; replay cost is interval length-1.
	// DP tracks Pareto states by boundary choices, then selects the least replay
	// cost feasible under budget (lexicographic tie-break on boundary indices).
	states := []planState{{}}
	// For each possible final boundary, retain the cheapest prefix state for
	// every retained-byte total. This is a bounded subset DP (at most 4096
	// states per layer after dominance pruning), rather than subset enumeration.
	for i := 0; i < n-1; i++ {
		next := append([]planState(nil), states...)
		for _, s := range states {
			start := 0
			if len(s.b) > 0 {
				start = s.b[len(s.b)-1]
			}
			var segment uint64
			for j := start; j <= i; j++ {
				segment, err = add(segment, sizes[j])
				if err != nil {
					break
				}
			}
			if err != nil {
				err = nil
				continue
			}
			retained, e := add(s.retained, sizes[i])
			if e != nil {
				continue
			}
			boundary := append(append([]int(nil), s.b...), i+1)
			segmentPeak, e := add(s.retained, segment)
			if e != nil {
				continue
			}
			peak := s.peak
			if segmentPeak > peak {
				peak = segmentPeak
			}
			next = append(next, planState{retained: retained, recompute: s.recompute + uint64(max(0, i-start)), peak: peak, b: boundary})
		}
		states = prune(next)
	}
	best := PlanResult{MemoryBudgetBytes: req.MemoryBudgetBytes, CheckpointBoundaries: []int{}, CheckpointLayerNames: []string{}, Explanation: "no checkpoint plan fits the requested activation memory budget"}
	minimumPeak := uint64(math.MaxUint64)
	for _, s := range states {
		start := 0
		if len(s.b) > 0 {
			start = s.b[len(s.b)-1]
		}
		var tail uint64
		for j := start; j < n; j++ {
			tail, err = add(tail, sizes[j])
			if err != nil {
				break
			}
		}
		if err != nil {
			continue
		}
		peak, e := add(s.retained, tail)
		if e != nil {
			continue
		}
		if s.peak > peak {
			peak = s.peak
		}
		if peak < minimumPeak {
			minimumPeak = peak
		}
		if peak > req.MemoryBudgetBytes {
			continue
		}
		recomp := s.recompute + uint64(max(0, n-start-1))
		if !best.Feasible || recomp < best.RecomputedLayerExecutions || recomp == best.RecomputedLayerExecutions && lexLess(s.b, best.CheckpointBoundaries) {
			best.Feasible = true
			best.PeakActivationBytes = peak
			best.CheckpointBoundaries = append([]int(nil), s.b...)
			best.RecomputedLayerExecutions = recomp
			best.RecomputationOverhead = float64(recomp) / float64(n)
			best.Explanation = "feasible plan selected with minimum estimated replay cost"
		}
	}
	if best.Feasible {
		for _, idx := range best.CheckpointBoundaries {
			if idx > 0 && idx <= n {
				best.CheckpointLayerNames = append(best.CheckpointLayerNames, m.Layers[idx-1].Name)
			}
		}
	} else {
		best.PeakActivationBytes = minimumPeak
		best.Explanation = fmt.Sprintf("budget %d bytes is below the minimum modeled peak of %d bytes", req.MemoryBudgetBytes, minimumPeak)
	}
	return best, nil
}

func max(a, b int) int {
	if a > b {
		return a
	}
	return b
}
func lexLess(a, b []int) bool {
	for i := 0; i < len(a) && i < len(b); i++ {
		if a[i] != b[i] {
			return a[i] < b[i]
		}
	}
	return len(a) < len(b)
}
func prune(in []planState) []planState {
	// Identical retained totals are interchangeable for future feasibility;
	// retain the state with lower replay cost and then lexicographically first boundaries.
	best := make(map[uint64]planState, len(in))
	for _, s := range in {
		old, ok := best[s.retained]
		if !ok || s.peak < old.peak || s.peak == old.peak && (s.recompute < old.recompute || s.recompute == old.recompute && lexLess(s.b, old.b)) {
			best[s.retained] = s
		}
	}
	out := make([]planState, 0, len(best))
	for _, s := range best {
		out = append(out, s)
	}
	return out
}
