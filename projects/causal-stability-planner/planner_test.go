package planner

import "testing"

func TestStableFrontierAndConservativeTombstones(t *testing.T) {
	base := Snapshot{
		Membership: []string{"a", "b"},
		Replicas:   []Replica{{ID: "a", Vector: Vector{"a": 4, "b": 2}}, {ID: "b", Vector: Vector{"a": 4, "b": 3}}},
		Tombstones: []Tombstone{
			{ID: "covered", DeletionContext: Vector{"a": 4, "b": 2}},
			{ID: "concurrent", DeletionContext: Vector{"a": 5, "b": 1}},
		},
	}
	got, err := Compute(base)
	if err != nil {
		t.Fatal(err)
	}
	if got.Frontier.Vector["a"] != 4 || got.Frontier.Vector["b"] != 2 {
		t.Fatalf("frontier = %v", got.Frontier.Vector)
	}
	decisions := make(map[string]bool)
	for _, decision := range got.Decisions {
		decisions[decision.ID] = decision.Eligible
	}
	if !decisions["covered"] || decisions["concurrent"] {
		t.Fatalf("unexpected decisions: %+v", got.Decisions)
	}
}

func TestMissingReplicaAndRegressionBlockReclamation(t *testing.T) {
	for _, replicas := range [][]Replica{
		{{ID: "a", Vector: Vector{"a": 3}}},
		{{ID: "a", Vector: Vector{"a": 2}, Previous: Vector{"a": 3}}, {ID: "b", Vector: Vector{"a": 4}}},
	} {
		got, err := Compute(Snapshot{Membership: []string{"a", "b"}, Replicas: replicas, Tombstones: []Tombstone{{ID: "x", DeletionContext: Vector{"a": 1}}}})
		if err != nil {
			t.Fatal(err)
		}
		if got.Frontier.Complete || got.Decisions[0].Eligible {
			t.Fatalf("unsafe state accepted: %+v", got)
		}
	}
}

func TestVectorValidationAndIncomparability(t *testing.T) {
	if err := ValidateVector(Vector{"unknown": 1}, []string{"a"}); err == nil {
		t.Fatal("accepted unknown vector component")
	}
	if cmp, incomparable := Compare(Vector{"a": 2}, Vector{"b": 2}, []string{"a", "b"}); !incomparable || cmp != 0 {
		t.Fatalf("comparison = %d, %t", cmp, incomparable)
	}
}
