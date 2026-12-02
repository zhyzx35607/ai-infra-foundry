package quantile

import (
	"errors"
	"math"
	"math/rand"
	"sort"
)

// Workload controls deterministic synthetic partition generation.
type Workload struct {
	Seed         int64   `json:"seed"`
	Count        int     `json:"count"`
	Partitions   int     `json:"partitions"`
	Skew         float64 `json:"skew"`
	MergeOrder   string  `json:"merge_order"`
	Distribution string  `json:"distribution"`
}

func Generate(w Workload) ([][]float64, error) {
	if w.Count < 0 || w.Partitions < 1 || w.Partitions > 1<<16 {
		return nil, errors.New("count must be nonnegative and partitions between 1 and 65536")
	}
	if math.IsNaN(w.Skew) || math.IsInf(w.Skew, 0) || w.Skew < 0 || w.Skew >= 1 {
		return nil, errors.New("skew must be in [0,1)")
	}
	if w.Distribution == "" {
		w.Distribution = "uniform"
	}
	if w.Distribution != "uniform" && w.Distribution != "skewed" {
		return nil, errors.New("distribution must be uniform or skewed")
	}
	rng := rand.New(rand.NewSource(w.Seed))
	parts := make([][]float64, w.Partitions)
	for i := range parts {
		parts[i] = make([]float64, 0, w.Count/w.Partitions+1)
	}
	for i := 0; i < w.Count; i++ {
		v := rng.Float64()
		if w.Distribution == "skewed" {
			v = v * v * v
		}
		p := rng.Intn(w.Partitions)
		if w.Skew > 0 && rng.Float64() < w.Skew {
			p = 0
		}
		parts[p] = append(parts[p], v)
	}
	return parts, nil
}

// MergePartitions merges every partition in the requested deterministic order.
func MergePartitions(parts [][]float64, config Config, order string) (*Summary, error) {
	if order == "" {
		order = "forward"
	}
	indexes := make([]int, len(parts))
	for i := range indexes {
		indexes[i] = i
	}
	switch order {
	case "forward":
	case "reverse":
		for i, j := 0, len(indexes)-1; i < j; i, j = i+1, j-1 {
			indexes[i], indexes[j] = indexes[j], indexes[i]
		}
	case "balanced":
		// Pairwise tree reduction makes grouping independent of input slice mutation.
		level := make([]*Summary, len(parts))
		for i, part := range parts {
			s, e := New(config)
			if e != nil {
				return nil, e
			}
			for _, v := range part {
				if e = s.Update(v); e != nil {
					return nil, e
				}
			}
			level[i] = s
		}
		if len(level) == 0 {
			return New(config)
		}
		for len(level) > 1 {
			next := make([]*Summary, 0, (len(level)+1)/2)
			for i := 0; i < len(level); i += 2 {
				if i+1 < len(level) {
					if e := level[i].Merge(level[i+1]); e != nil {
						return nil, e
					}
				}
				next = append(next, level[i])
			}
			level = next
		}
		return level[0], nil
	default:
		return nil, errors.New("merge_order must be forward, reverse, or balanced")
	}
	result, e := New(config)
	if e != nil {
		return nil, e
	}
	for _, i := range indexes {
		shard, e := New(config)
		if e != nil {
			return nil, e
		}
		for _, v := range parts[i] {
			if e = shard.Update(v); e != nil {
				return nil, e
			}
		}
		if e = result.Merge(shard); e != nil {
			return nil, e
		}
	}
	return result, nil
}

func ExactNearestRank(values []float64, q float64) (float64, error) {
	if len(values) == 0 {
		return 0, errors.New("exact quantile requires samples")
	}
	if math.IsNaN(q) || q < 0 || q > 1 {
		return 0, errors.New("quantile must be in [0,1]")
	}
	sorted := append([]float64(nil), values...)
	sort.Float64s(sorted)
	if q == 0 {
		return sorted[0], nil
	}
	rank := int(math.Ceil(q*float64(len(sorted)))) - 1
	if rank < 0 {
		rank = 0
	}
	return sorted[rank], nil
}

// ObservedRankError measures distance from q to the empirical rank interval
// occupied by estimate, counting ties as an interval.
func ObservedRankError(values []float64, estimate, q float64) float64 {
	less, equal := 0, 0
	for _, v := range values {
		if v < estimate {
			less++
		} else if v == estimate {
			equal++
		}
	}
	lo, hi := float64(less)/float64(len(values)), float64(less+equal)/float64(len(values))
	if q < lo {
		return lo - q
	}
	if q > hi {
		return q - hi
	}
	return 0
}
