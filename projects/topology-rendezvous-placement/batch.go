package placement

import (
	"fmt"
	"sort"
)

// Placement records the preferred-rank candidate that accepted a key in a
// capacity-constrained batch plan. Rank is one-based, so one means the
// highest-ranked rendezvous candidate was used.
type Placement struct {
	Key    string  `json:"key"`
	NodeID string  `json:"node_id"`
	Rank   int     `json:"rank"`
	Score  float64 `json:"score"`
}

// Overflow describes a key for which every ranked node had no remaining
// capacity. RankedCandidates preserves rendezvous preference order.
type Overflow struct {
	Key              string   `json:"key"`
	Reason           string   `json:"reason"`
	RankedCandidates []string `json:"ranked_candidates"`
}

// CapacityViolation is reserved for an oversubscribed node. PlanBatch enforces
// hard capacities, so a successful plan always has an empty violation list;
// unresolved demand is represented in Overflow instead.
type CapacityViolation struct {
	NodeID   string `json:"node_id"`
	Capacity int    `json:"capacity"`
	Assigned int    `json:"assigned"`
	Excess   int    `json:"excess"`
}

// BatchPlan is a deterministic assignment of keys under node capacities.
// Loads includes every supplied node, including nodes with no assignments.
type BatchPlan struct {
	Placements         []Placement         `json:"placements"`
	Overflow           []Overflow          `json:"overflow"`
	Loads              map[string]int      `json:"loads"`
	CapacityViolations []CapacityViolation `json:"capacity_violations"`
}

// PlanBatch assigns each unique key to a ranked node while respecting hard
// capacities. Keys are processed in lexical order, and an augmenting-path
// search moves already placed keys only when needed to avoid preventable
// overflow. Candidate order always follows weighted rendezvous rank.
func PlanBatch(keys []string, nodes []Node, seed uint64) (BatchPlan, error) {
	plan := BatchPlan{
		Placements:         make([]Placement, 0, len(keys)),
		Overflow:           make([]Overflow, 0),
		Loads:              make(map[string]int, len(nodes)),
		CapacityViolations: make([]CapacityViolation, 0),
	}

	for _, node := range nodes {
		if node.Capacity < 0 {
			return BatchPlan{}, fmt.Errorf("node %q has negative capacity %d", node.ID, node.Capacity)
		}
		plan.Loads[node.ID] = 0
	}

	// Validate node identities even for an empty key batch.
	if _, err := Rank("", nodes, seed); err != nil {
		return BatchPlan{}, err
	}

	orderedKeys := append([]string(nil), keys...)
	sort.Strings(orderedKeys)
	for i := 1; i < len(orderedKeys); i++ {
		if orderedKeys[i] == orderedKeys[i-1] {
			return BatchPlan{}, fmt.Errorf("duplicate key %q", orderedKeys[i])
		}
	}

	if len(orderedKeys) == 0 {
		return plan, nil
	}

	// Cache all rankings once. The candidate set and its order remain the same
	// throughout the matching pass; only node occupancy changes.
	rankings := make([][]RankedNode, len(orderedKeys))
	for i, key := range orderedKeys {
		ranking, err := Rank(key, nodes, seed)
		if err != nil {
			return BatchPlan{}, err
		}
		rankings[i] = ranking
	}

	capacities := make(map[string]int, len(nodes))
	totalCapacity := 0
	for _, node := range nodes {
		capacities[node.ID] = node.Capacity
		// The batch can contain at most len(keys) assignments. Saturating the
		// sum avoids integer overflow on deliberately large capacities.
		if totalCapacity < len(orderedKeys) {
			remaining := len(orderedKeys) - totalCapacity
			if node.Capacity >= remaining {
				totalCapacity = len(orderedKeys)
			} else {
				totalCapacity += node.Capacity
			}
		}
	}
	assigned := make([]string, len(orderedKeys))
	owners := make(map[string][]int, len(nodes))

	var augment func(int, map[string]bool) bool
	augment = func(keyIndex int, seen map[string]bool) bool {
		for _, candidate := range rankings[keyIndex] {
			nodeID := candidate.Node.ID
			if seen[nodeID] {
				continue
			}
			seen[nodeID] = true

			if len(owners[nodeID]) < capacities[nodeID] {
				if prior := assigned[keyIndex]; prior != "" {
					owners[prior] = removeOwner(owners[prior], keyIndex)
				}
				assigned[keyIndex] = nodeID
				owners[nodeID] = append(owners[nodeID], keyIndex)
				return true
			}

			// Prefer moving the most recently admitted occupant first. This is
			// stable and preserves earlier assignments whenever either path can
			// satisfy the new key.
			currentOwners := append([]int(nil), owners[nodeID]...)
			for i := len(currentOwners) - 1; i >= 0; i-- {
				if augment(currentOwners[i], seen) {
					if prior := assigned[keyIndex]; prior != "" {
						owners[prior] = removeOwner(owners[prior], keyIndex)
					}
					assigned[keyIndex] = nodeID
					owners[nodeID] = append(owners[nodeID], keyIndex)
					return true
				}
			}
		}
		return false
	}

	appendOverflow := func(i int) {
		candidates := make([]string, len(rankings[i]))
		for j, candidate := range rankings[i] {
			candidates[j] = candidate.Node.ID
		}
		reason := "no nodes have available capacity"
		if len(candidates) == 0 {
			reason = "no candidate nodes"
		}
		plan.Overflow = append(plan.Overflow, Overflow{
			Key:              orderedKeys[i],
			Reason:           reason,
			RankedCandidates: candidates,
		})
	}

	placedCount := 0
	for i := range orderedKeys {
		// Once total hard capacity is consumed, later keys cannot become
		// placeable. Avoid exploring a futile augmenting search per overflow.
		if placedCount == totalCapacity {
			appendOverflow(i)
			continue
		}
		if augment(i, make(map[string]bool, len(nodes))) {
			placedCount++
		} else {
			appendOverflow(i)
		}
	}

	// Emit placements by key rather than assignment traversal order.
	for keyIndex, nodeID := range assigned {
		if nodeID == "" {
			continue
		}
		for _, candidate := range rankings[keyIndex] {
			if candidate.Node.ID == nodeID {
				plan.Placements = append(plan.Placements, Placement{
					Key:    orderedKeys[keyIndex],
					NodeID: nodeID,
					Rank:   candidate.Rank,
					Score:  candidate.Score,
				})
				plan.Loads[nodeID]++
				break
			}
		}
	}

	return plan, nil
}

func removeOwner(owners []int, keyIndex int) []int {
	for i, owner := range owners {
		if owner == keyIndex {
			copy(owners[i:], owners[i+1:])
			return owners[:len(owners)-1]
		}
	}
	return owners
}

// Migration records a key whose assigned node changed between snapshots.
type Migration struct {
	Key  string `json:"key"`
	From string `json:"from"`
	To   string `json:"to"`
}

// MigrationPlan compares capacity-aware assignments from two membership
// snapshots. Moves contains only keys assigned in both snapshots whose node
// changed; additions, removals, and unplaceable keys remain visible in the
// Old and New plans.
type MigrationPlan struct {
	Old   BatchPlan   `json:"old"`
	New   BatchPlan   `json:"new"`
	Moves []Migration `json:"moves"`
}

// PlanMigration builds both membership plans and reports assigned keys that
// must move to a different node in the new snapshot.
func PlanMigration(keys []string, oldNodes, newNodes []Node, seed uint64) (MigrationPlan, error) {
	oldPlan, err := PlanBatch(keys, oldNodes, seed)
	if err != nil {
		return MigrationPlan{}, fmt.Errorf("plan old membership: %w", err)
	}
	newPlan, err := PlanBatch(keys, newNodes, seed)
	if err != nil {
		return MigrationPlan{}, fmt.Errorf("plan new membership: %w", err)
	}

	oldAssignments := make(map[string]string, len(oldPlan.Placements))
	for _, assignment := range oldPlan.Placements {
		oldAssignments[assignment.Key] = assignment.NodeID
	}
	newAssignments := make(map[string]string, len(newPlan.Placements))
	for _, assignment := range newPlan.Placements {
		newAssignments[assignment.Key] = assignment.NodeID
	}

	moves := make([]Migration, 0)
	for _, key := range uniqueSorted(keys) {
		from, wasAssigned := oldAssignments[key]
		to, isAssigned := newAssignments[key]
		if wasAssigned && isAssigned && from != to {
			moves = append(moves, Migration{Key: key, From: from, To: to})
		}
	}

	return MigrationPlan{Old: oldPlan, New: newPlan, Moves: moves}, nil
}

func uniqueSorted(keys []string) []string {
	ordered := append([]string(nil), keys...)
	sort.Strings(ordered)
	result := ordered[:0]
	for _, key := range ordered {
		if len(result) == 0 || result[len(result)-1] != key {
			result = append(result, key)
		}
	}
	return result
}
