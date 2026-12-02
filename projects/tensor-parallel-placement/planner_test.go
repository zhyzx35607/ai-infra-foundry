package placement

import (
	"reflect"
	"strings"
	"testing"
)

func seeded() Topology {
	return Topology{Devices: []Device{{"a", 1000}, {"b", 1000}, {"c", 1000}, {"d", 1000}}, Links: []Link{{"a", "b", 1_000_000, 1}, {"b", "c", 1_000_000, 1}, {"c", "d", 1_000_000, 1}, {"d", "a", 1_000_000, 1}}}
}
func TestDeterministicPlacementAndRingEstimate(t *testing.T) {
	w := Workload{ParallelDegree: 4, MemoryPerRankBytes: 100, CollectiveBytes: 400, Collective: "ring"}
	a, e := Plan(seeded(), w, Config{})
	if e != nil {
		t.Fatal(e)
	}
	b, e := Plan(seeded(), w, Config{})
	if e != nil {
		t.Fatal(e)
	}
	if !reflect.DeepEqual(a, b) {
		t.Fatalf("non-deterministic: %#v %#v", a, b)
	}
	if !a.Feasible || !reflect.DeepEqual(a.Mapping, []string{"a", "b", "c", "d"}) {
		t.Fatalf("placement: %#v", a)
	}
	if a.EstimatedMicros != 2424 || a.HopCount != 24 {
		t.Fatalf("ring estimate %v, hops %d; want 2424 and 24", a.EstimatedMicros, a.HopCount)
	}
}
func TestInfeasibleMemoryAndRankCount(t *testing.T) {
	w := Workload{ParallelDegree: 2, MemoryPerRankBytes: 1001, CollectiveBytes: 8, Collective: "ring"}
	r, e := Plan(seeded(), w, Config{})
	if e != nil || r.Feasible || len(r.Rejected) == 0 || !strings.Contains(r.Rejected[0], "memory") {
		t.Fatalf("memory: %#v %v", r, e)
	}
	w.MemoryPerRankBytes = 1
	w.ParallelDegree = 5
	r, e = Plan(seeded(), w, Config{})
	if e != nil || r.Feasible || len(r.Rejected) == 0 || !strings.Contains(r.Rejected[0], "rank count") {
		t.Fatalf("ranks: %#v %v", r, e)
	}
}

func TestRingSymmetryDoesNotForceDeviceZero(t *testing.T) {
	top := seeded()
	top.Devices[0].MemoryBytes = 1
	r, err := Plan(top, Workload{ParallelDegree: 2, MemoryPerRankBytes: 100, CollectiveBytes: 8, Collective: "ring"}, Config{})
	if err != nil || !r.Feasible || r.Mapping[0] == "a" {
		t.Fatalf("valid placement excluding low-memory device was missed: %#v %v", r, err)
	}
}
