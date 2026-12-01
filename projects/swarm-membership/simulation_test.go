package swarm

import (
	"reflect"
	"testing"
)

func TestSimulationDeterministicFaultScenarios(t *testing.T) {
	cfg := SimulationConfig{Nodes: 6, Seed: 77, Loss: .08, Delay: .1, Reorder: .05, Rounds: 60, Fanout: 3, CrashAt: map[string]int{"node-5": 8}}
	a, err := RunSimulation(cfg)
	if err != nil {
		t.Fatal(err)
	}
	b, err := RunSimulation(cfg)
	if err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(a, b) {
		t.Fatalf("same-seed runs differ: %+v / %+v", a, b)
	}
	if !a.Bounded || a.CrashDetections < 1 {
		t.Fatalf("expected bounded crash convergence, got %+v", a)
	}
	if len(a.FinalMembers) != 5 {
		t.Fatalf("expected five live members, got %v", a.FinalMembers)
	}
}

func TestSimulationToleratesTransientLoss(t *testing.T) {
	r, err := RunSimulation(SimulationConfig{Nodes: 5, Seed: 9, Loss: .2, Delay: .1, Reorder: .1, Rounds: 80, Fanout: 3})
	if err != nil {
		t.Fatal(err)
	}
	if !r.Bounded || len(r.FinalMembers) != 5 || r.CrashDetections != 0 {
		t.Fatalf("transient faults did not recover: %+v", r)
	}
}
