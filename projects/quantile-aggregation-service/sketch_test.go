package quantile

import (
	"math"
	"reflect"
	"testing"
)

func TestMergeBoundedAndCompatibility(t *testing.T) {
	cfg := Config{MaxCentroids: 16}
	a, _ := New(cfg)
	b, _ := New(cfg)
	for i := 0; i < 10000; i++ {
		target := a
		if i%3 == 0 {
			target = b
		}
		if err := target.Update(float64(i)); err != nil {
			t.Fatal(err)
		}
	}
	if err := a.Merge(b); err != nil {
		t.Fatal(err)
	}
	if a.Count() != 10000 || a.Retained() > cfg.MaxCentroids {
		t.Fatalf("unexpected diagnostics: %+v", a.Diagnostics())
	}
	other, _ := New(Config{MaxCentroids: 17})
	if err := a.Merge(other); err == nil {
		t.Fatal("incompatible configuration accepted")
	}
}

func TestQueriesAndInsufficientSamples(t *testing.T) {
	s, _ := New(Config{MaxCentroids: 8})
	if _, small, err := s.Quantile(.5); err != nil || !small {
		t.Fatalf("empty query: small=%v err=%v", small, err)
	}
	if err := s.Update(math.NaN()); err == nil {
		t.Fatal("NaN accepted")
	}
	_ = s.Update(4)
	if _, small, err := s.Quantile(.5); err != nil || !small {
		t.Fatalf("single sample query: small=%v err=%v", small, err)
	}
	_ = s.Update(9)
	if got, small, err := s.Quantile(1); err != nil || small || got != 9 {
		t.Fatalf("max query got %v small %v err %v", got, small, err)
	}
	if _, _, err := s.Quantile(1.1); err == nil {
		t.Fatal("invalid q accepted")
	}
}

func TestWorkloadAndMergeOrdersDeterministic(t *testing.T) {
	w := Workload{Seed: 37, Count: 4000, Partitions: 11, Skew: .8, Distribution: "skewed"}
	parts, err := Generate(w)
	if err != nil {
		t.Fatal(err)
	}
	cfg := Config{MaxCentroids: 32}
	first, err := MergePartitions(parts, cfg, "forward")
	if err != nil {
		t.Fatal(err)
	}
	repeat, err := MergePartitions(parts, cfg, "forward")
	if err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(first.items, repeat.items) {
		t.Fatal("same seed and order produced different summary")
	}
	for _, order := range []string{"forward", "reverse", "balanced"} {
		s, err := MergePartitions(parts, cfg, order)
		if err != nil {
			t.Fatal(err)
		}
		if s.Count() != uint64(w.Count) || s.Retained() > cfg.MaxCentroids {
			t.Fatalf("invalid %s summary: %+v", order, s.Diagnostics())
		}
	}
}

func TestRankErrorMeasurementAgainstExact(t *testing.T) {
	parts, err := Generate(Workload{Seed: 5, Count: 5000, Partitions: 7, Skew: .65, Distribution: "uniform"})
	if err != nil {
		t.Fatal(err)
	}
	all := make([]float64, 0, 5000)
	for _, p := range parts {
		all = append(all, p...)
	}
	s, err := MergePartitions(parts, Config{MaxCentroids: 64}, "balanced")
	if err != nil {
		t.Fatal(err)
	}
	for _, q := range []float64{.5, .9, .99} {
		estimate, _, err := s.Quantile(q)
		if err != nil {
			t.Fatal(err)
		}
		exact, err := ExactNearestRank(all, q)
		if err != nil {
			t.Fatal(err)
		}
		if math.IsNaN(exact) || ObservedRankError(all, estimate, q) > 1 {
			t.Fatalf("invalid error at %g", q)
		}
	}
}
