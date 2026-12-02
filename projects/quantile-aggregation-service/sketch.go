// Package quantile provides bounded, deterministic partitioned quantile
// aggregation. Its rank-error diagnostic is conservative and data dependent.
package quantile

import (
	"errors"
	"fmt"
	"math"
	"sort"
)

// Config defines the canonicalization budget shared by compatible partitions.
type Config struct {
	MaxCentroids int `json:"max_centroids"`
}

func (c Config) Validate() error {
	if c.MaxCentroids < 2 || c.MaxCentroids > 1<<20 {
		return errors.New("max_centroids must be between 2 and 1048576")
	}
	return nil
}

type centroid struct {
	Mean   float64 `json:"mean"`
	Weight uint64  `json:"weight"`
	Low    float64 `json:"low"`
	High   float64 `json:"high"`
	Error  uint64  `json:"error"`
}

// Summary retains at most Config.MaxCentroids weighted representatives.
// The exported fields are intentionally hidden to protect its invariants.
type Summary struct {
	config Config
	count  uint64
	min    float64
	max    float64
	has    bool
	items  []centroid
}

// Diagnostics describes retained state and an upper bound on normalized rank
// displacement. It uses each centroid's value interval because its arithmetic
// mean can lie between empirical values and have a narrow rank interval.
type Diagnostics struct {
	Count              uint64  `json:"count"`
	Retained           int     `json:"retained_centroids"`
	Capacity           int     `json:"capacity"`
	RankErrorBound     float64 `json:"rank_error_bound"`
	InsufficientSample bool    `json:"insufficient_samples"`
}

func New(config Config) (*Summary, error) {
	if err := config.Validate(); err != nil {
		return nil, err
	}
	return &Summary{config: config}, nil
}

func (s *Summary) Config() Config { return s.config }
func (s *Summary) Count() uint64  { return s.count }
func (s *Summary) Retained() int  { return len(s.items) }

func (s *Summary) Update(value float64) error {
	if math.IsNaN(value) || math.IsInf(value, 0) {
		return errors.New("value must be finite")
	}
	if s.count == math.MaxUint64 {
		return errors.New("observation count overflow")
	}
	s.count++
	if !s.has {
		s.min, s.max, s.has = value, value, true
	} else {
		s.min = math.Min(s.min, value)
		s.max = math.Max(s.max, value)
	}
	s.items = append(s.items, centroid{Mean: value, Weight: 1, Low: value, High: value})
	s.normalize()
	return nil
}

// Merge combines a compatible partition. Both operands remain independently usable.
func (s *Summary) Merge(other *Summary) error {
	if s == nil || other == nil {
		return errors.New("summary must not be nil")
	}
	if s.config != other.config {
		return fmt.Errorf("incompatible configurations: %+v and %+v", s.config, other.config)
	}
	if math.MaxUint64-s.count < other.count {
		return errors.New("observation count overflow")
	}
	merged := make([]centroid, 0, len(s.items)+len(other.items))
	merged = append(merged, s.items...)
	merged = append(merged, other.items...)
	s.items = merged
	s.count += other.count
	if other.has {
		if !s.has {
			s.min, s.max, s.has = other.min, other.max, true
		} else {
			s.min = math.Min(s.min, other.min)
			s.max = math.Max(s.max, other.max)
		}
	}
	s.normalize()
	return nil
}

// Quantile returns the representative at the nearest-rank target ceil(q*n).
// The value's rank can differ from q by at most Diagnostics().RankErrorBound
// plus one observation's normalized rank for nearest-rank rounding.
// Fewer than two samples are flagged as insufficient for an empirical estimate.
func (s *Summary) Quantile(q float64) (float64, bool, error) {
	if math.IsNaN(q) || math.IsInf(q, 0) || q < 0 || q > 1 {
		return 0, false, errors.New("quantile must be in [0,1]")
	}
	if s.count == 0 {
		return 0, true, nil
	}
	if q == 0 {
		return s.min, s.count < 2, nil
	}
	if q == 1 {
		return s.max, s.count < 2, nil
	}
	target := uint64(math.Ceil(q * float64(s.count)))
	if target == 0 {
		target = 1
	}
	var rank uint64
	for _, item := range s.items {
		rank += item.Weight
		if rank >= target {
			return item.Mean, s.count < 2, nil
		}
	}
	return s.max, s.count < 2, nil
}

func (s *Summary) Diagnostics() Diagnostics {
	maxWeight := uint64(0)
	for _, item := range s.items {
		// Values in a centroid's interval can cross the target rank even when
		// the chosen mean's empirical rank interval is narrow.
		span := item.Weight + 2*item.Error
		if span > maxWeight {
			maxWeight = span
		}
	}
	bound := 0.0
	if s.count > 0 {
		bound = float64(maxWeight) / float64(s.count)
	}
	return Diagnostics{Count: s.count, Retained: len(s.items), Capacity: s.config.MaxCentroids, RankErrorBound: bound, InsufficientSample: s.count < 2}
}

func (s *Summary) normalize() {
	sort.Slice(s.items, func(i, j int) bool { return s.items[i].Mean < s.items[j].Mean })
	for len(s.items) > s.config.MaxCentroids {
		best := 0
		bestWeight := s.items[0].Weight + s.items[1].Weight
		for i := 1; i < len(s.items)-1; i++ {
			weight := s.items[i].Weight + s.items[i+1].Weight
			if weight < bestWeight {
				best, bestWeight = i, weight
			}
		}
		a, b := s.items[best], s.items[best+1]
		weight := a.Weight + b.Weight
		mean := a.Mean/2 + b.Mean/2
		if a.Mean == b.Mean {
			mean = a.Mean
		}
		low, high := a.Low, b.High
		if low > high {
			low, high = b.Low, a.High
		}
		error := (weight-1)/2 + a.Error + b.Error
		s.items[best] = centroid{Mean: mean, Weight: weight, Low: low, High: high, Error: error}
		copy(s.items[best+1:], s.items[best+2:])
		s.items = s.items[:len(s.items)-1]
	}
}
