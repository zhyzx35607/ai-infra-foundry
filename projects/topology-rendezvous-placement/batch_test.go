package placement

import (
	"reflect"
	"testing"
)

func TestPlanBatchFindsAvailableFallbackWithoutExceedingCapacity(t *testing.T) {
	nodes := []Node{
		{ID: "east", Weight: 1, Capacity: 1},
		{ID: "west", Weight: 1, Capacity: 1},
	}

	// Pick two real keys that share a preferred node so this exercises an
	// augmenting fallback rather than merely filling two independent choices.
	keysByFirst := map[string][]string{}
	for i := 0; i < 32; i++ {
		key := string(rune('a' + i))
		ranking, err := Rank(key, nodes, 7319)
		if err != nil {
			t.Fatal(err)
		}
		keysByFirst[ranking[0].Node.ID] = append(keysByFirst[ranking[0].Node.ID], key)
	}
	var keys []string
	for _, group := range keysByFirst {
		if len(group) >= 2 {
			keys = append(keys, group[0], group[1])
			break
		}
	}
	if len(keys) != 2 {
		t.Fatal("failed to find two keys with the same first-ranked node")
	}

	plan, err := PlanBatch(keys, nodes, 7319)
	if err != nil {
		t.Fatal(err)
	}
	if len(plan.Placements) != 2 || len(plan.Overflow) != 0 {
		t.Fatalf("expected both keys to fit using fallback, got placements=%v overflow=%v", plan.Placements, plan.Overflow)
	}
	if plan.Loads["east"] > 1 || plan.Loads["west"] > 1 {
		t.Fatalf("hard capacity exceeded: loads=%v", plan.Loads)
	}
	fallback := false
	for _, assignment := range plan.Placements {
		fallback = fallback || assignment.Rank > 1
	}
	if !fallback {
		t.Fatalf("expected a ranked fallback assignment, got %v", plan.Placements)
	}

	// Input order does not affect the result.
	reversed, err := PlanBatch([]string{keys[1], keys[0]}, nodes, 7319)
	if err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(plan.Placements, reversed.Placements) {
		t.Fatalf("plan depends on input order: %v vs %v", plan.Placements, reversed.Placements)
	}
}

func TestPlanBatchReportsOverflowAndZeroCapacity(t *testing.T) {
	plan, err := PlanBatch([]string{"a", "b"}, []Node{
		{ID: "only", Weight: 1, Capacity: 1},
		{ID: "offline", Weight: 1, Capacity: 0},
	}, 9)
	if err != nil {
		t.Fatal(err)
	}
	if len(plan.Placements) != 1 || len(plan.Overflow) != 1 {
		t.Fatalf("expected one placement and one overflow, got %v / %v", plan.Placements, plan.Overflow)
	}
	if plan.Loads["only"] != 1 || plan.Loads["offline"] != 0 {
		t.Fatalf("unexpected loads: %v", plan.Loads)
	}
	if len(plan.CapacityViolations) != 0 {
		t.Fatalf("hard-cap planner should not oversubscribe: %v", plan.CapacityViolations)
	}
	if len(plan.Overflow[0].RankedCandidates) != 2 {
		t.Fatalf("overflow should retain ranked candidates: %+v", plan.Overflow[0])
	}

	empty, err := PlanBatch([]string{"a"}, nil, 9)
	if err != nil {
		t.Fatal(err)
	}
	if len(empty.Overflow) != 1 || empty.Overflow[0].Reason != "no candidate nodes" {
		t.Fatalf("expected explicit no-node overflow, got %+v", empty.Overflow)
	}
}

func TestPlanBatchRejectsInvalidInput(t *testing.T) {
	if _, err := PlanBatch([]string{"x"}, []Node{{ID: "bad", Weight: 1, Capacity: -1}}, 0); err == nil {
		t.Fatal("negative capacity should be rejected")
	}
	if _, err := PlanBatch([]string{"x", "x"}, []Node{{ID: "ok", Weight: 1, Capacity: 2}}, 0); err == nil {
		t.Fatal("duplicate keys should be rejected")
	}
}

func TestPlanMigrationReportsOnlyChangedAssignedKeys(t *testing.T) {
	keys := []string{"alpha", "beta", "gamma", "delta"}
	oldNodes := []Node{
		{ID: "a", Weight: 1, Capacity: 4},
		{ID: "b", Weight: 1, Capacity: 4},
	}
	newNodes := []Node{
		{ID: "b", Weight: 1, Capacity: 4},
		{ID: "c", Weight: 1, Capacity: 4},
	}

	first, err := PlanMigration(keys, oldNodes, newNodes, 73)
	if err != nil {
		t.Fatal(err)
	}
	second, err := PlanMigration(keys, oldNodes, newNodes, 73)
	if err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(first, second) {
		t.Fatal("migration plan is not deterministic")
	}
	oldByKey := map[string]string{}
	for _, assignment := range first.Old.Placements {
		oldByKey[assignment.Key] = assignment.NodeID
	}
	newByKey := map[string]string{}
	for _, assignment := range first.New.Placements {
		newByKey[assignment.Key] = assignment.NodeID
	}
	for _, move := range first.Moves {
		if oldByKey[move.Key] != move.From || newByKey[move.Key] != move.To || move.From == move.To {
			t.Fatalf("move does not reflect plans: %+v", move)
		}
	}
	wantMoves := 0
	for key, from := range oldByKey {
		if to, ok := newByKey[key]; ok && from != to {
			wantMoves++
		}
	}
	if len(first.Moves) != wantMoves {
		t.Fatalf("reported %d moves, want %d", len(first.Moves), wantMoves)
	}
}
