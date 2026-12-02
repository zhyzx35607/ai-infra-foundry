package planner

import (
	"math"
	"testing"
)

func TestEstimateAndOverflow(t *testing.T) {
	m := Model{Microbatch: 2, Layers: []Layer{{Name: "a", Shape: []uint64{3}, Precision: 16}, {Name: "b", Shape: []uint64{2}, Precision: 8}}}
	e, err := EstimateActivations(m, 0)
	if err != nil {
		t.Fatal(err)
	}
	if e.ActivationBytes != 16 || e.LayerBytes[0] != 12 || e.LayerBytes[1] != 4 {
		t.Fatalf("unexpected estimate: %+v", e)
	}
	m.Layers[0].Shape = []uint64{math.MaxUint64}
	if _, err = EstimateActivations(m, 0); err == nil {
		t.Fatal("expected overflow rejection")
	}
}

func TestPlannerFeasibleAndInfeasible(t *testing.T) {
	m := Model{Microbatch: 1, Layers: []Layer{{Name: "a", Shape: []uint64{8}, Precision: 8}, {Name: "b", Shape: []uint64{8}, Precision: 8}, {Name: "c", Shape: []uint64{8}, Precision: 8}}}
	p, err := Plan(m, PlanRequest{MemoryBudgetBytes: 24})
	if err != nil {
		t.Fatal(err)
	}
	if !p.Feasible || p.PeakActivationBytes > 24 {
		t.Fatalf("expected feasible plan: %+v", p)
	}
	p, err = Plan(m, PlanRequest{MemoryBudgetBytes: 7})
	if err != nil {
		t.Fatal(err)
	}
	if p.Feasible || p.Explanation == "" {
		t.Fatalf("expected infeasible explanation: %+v", p)
	}
}
