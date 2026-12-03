package placement

import "testing"

func TestSelectReplicasHonorsRackZoneAndNodeRules(t *testing.T) {
	nodes := []Node{
		{ID: "a1", Weight: 1, Rack: "a", Zone: "east"},
		{ID: "a2", Weight: 2, Rack: "a", Zone: "east"},
		{ID: "b1", Weight: 1, Rack: "b", Zone: "west"},
		{ID: "c1", Weight: 1, Rack: "c", Zone: "west"},
		{ID: "d1", Weight: 1, Rack: "d", Zone: "east"},
	}
	result, err := SelectReplicas("partition-1", nodes, 8, ReplicaConstraints{
		Replicas: 4, MinRacks: 3, MinZones: 2, MaxPerRack: 2, MaxPerZone: 3,
	})
	if err != nil {
		t.Fatal(err)
	}
	if result.Infeasibility != nil {
		t.Fatalf("feasible topology reported as infeasible: %#v", result.Infeasibility)
	}
	ids, racks, zones := map[string]bool{}, map[string]bool{}, map[string]bool{}
	for _, replica := range result.Replicas {
		if ids[replica.Node.ID] {
			t.Fatalf("duplicate node selected: %q", replica.Node.ID)
		}
		ids[replica.Node.ID] = true
		racks[replica.Node.Rack] = true
		zones[replica.Node.Zone] = true
	}
	if len(result.Replicas) != 4 || len(racks) < 3 || len(zones) < 2 {
		t.Fatalf("selector violated feasible constraints: %#v", result)
	}
}

func TestSelectReplicasReportsImpossibleDiversity(t *testing.T) {
	nodes := []Node{
		{ID: "a1", Weight: 1, Rack: "a", Zone: "east"},
		{ID: "a2", Weight: 1, Rack: "a", Zone: "east"},
		{ID: "b1", Weight: 1, Rack: "b", Zone: "east"},
	}
	result, err := SelectReplicas("partition-2", nodes, 8, ReplicaConstraints{
		Replicas: 3, MinRacks: 3, MinZones: 2,
	})
	if err != nil {
		t.Fatal(err)
	}
	if len(result.Replicas) != 3 || result.Infeasibility == nil {
		t.Fatalf("expected full best-effort set with diagnostics, got %#v", result)
	}
	diagnostic := result.Infeasibility
	if diagnostic.AvailableDistinctNodes != 3 || diagnostic.AvailableRacks != 2 || diagnostic.AvailableZones != 1 {
		t.Fatalf("incorrect topology availability: %#v", diagnostic)
	}
	if len(diagnostic.Violations) != 2 || diagnostic.Violations[0] != "requires at least 3 racks but selection spans 2" || diagnostic.Violations[1] != "requires at least 2 zones but selection spans 1" {
		t.Fatalf("unexpected diagnostics: %#v", diagnostic.Violations)
	}
}

func TestSelectReplicasZeroCountChecksTopologyRules(t *testing.T) {
	nodes := []Node{{ID: "a", Weight: 1, Rack: "rack-a", Zone: "zone-a"}}
	result, err := SelectReplicas("empty", nodes, 5, ReplicaConstraints{MinRacks: 1})
	if err != nil {
		t.Fatal(err)
	}
	if len(result.Replicas) != 0 || result.Infeasibility == nil || len(result.Infeasibility.Violations) != 1 {
		t.Fatalf("zero replicas with a required rack should be infeasible: %#v", result)
	}
}
