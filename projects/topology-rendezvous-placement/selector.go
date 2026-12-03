package placement

import (
	"fmt"
	"sort"
)

// ReplicaConstraints describes hard topology rules for a replica set. A zero
// MaxPerRack or MaxPerZone means unlimited. Node IDs are always distinct in a
// selection because one physical node is one candidate.
type ReplicaConstraints struct {
	Replicas   int `json:"replicas"`
	MinRacks   int `json:"min_racks,omitempty"`
	MinZones   int `json:"min_zones,omitempty"`
	MaxPerRack int `json:"max_per_rack,omitempty"`
	MaxPerZone int `json:"max_per_zone,omitempty"`
}

// Infeasibility explains topology constraints that the returned best-effort
// selection could not meet.
type Infeasibility struct {
	RequestedReplicas      int      `json:"requested_replicas"`
	SelectedReplicas       int      `json:"selected_replicas"`
	AvailableDistinctNodes int      `json:"available_distinct_nodes"`
	AvailableRacks         int      `json:"available_racks"`
	AvailableZones         int      `json:"available_zones"`
	Violations             []string `json:"violations"`
}

// ReplicaSelection contains the preferred weighted order filtered through
// topology constraints. When no fully feasible set exists, Replicas contains
// a deterministic best-effort placement and Infeasibility names the unmet
// rules instead of silently claiming the topology is valid.
type ReplicaSelection struct {
	Replicas      []RankedNode   `json:"replicas"`
	Infeasibility *Infeasibility `json:"infeasibility,omitempty"`
}

// SelectReplicas chooses a weighted-rendezvous-ranked replica set. It searches
// candidates in ranking order and returns the highest-ranked feasible subset.
// If the requested count or diversity cannot be achieved, it returns a stable
// best-effort set plus diagnostics. Invalid constraints or nodes are errors.
func SelectReplicas(key string, nodes []Node, seed uint64, constraints ReplicaConstraints) (ReplicaSelection, error) {
	if constraints.Replicas < 0 || constraints.MinRacks < 0 || constraints.MinZones < 0 || constraints.MaxPerRack < 0 || constraints.MaxPerZone < 0 {
		return ReplicaSelection{}, fmt.Errorf("replica counts and topology limits must not be negative")
	}
	ranked, err := Rank(key, nodes, seed)
	if err != nil {
		return ReplicaSelection{}, err
	}
	target := constraints.Replicas
	if target > len(ranked) {
		target = len(ranked)
	}
	selected, feasible := findFeasibleSet(ranked, target, constraints)
	if !feasible {
		selected = bestEffortSet(ranked, target, constraints)
	}
	result := ReplicaSelection{Replicas: selected}
	violations := selectionViolations(selected, constraints)
	if constraints.Replicas > len(ranked) {
		violations = append(violations, fmt.Sprintf("requested %d replicas but only %d distinct nodes are available", constraints.Replicas, len(ranked)))
	}
	if len(violations) > 0 {
		racks, zones := topologyAvailability(nodes)
		result.Infeasibility = &Infeasibility{
			RequestedReplicas:      constraints.Replicas,
			SelectedReplicas:       len(selected),
			AvailableDistinctNodes: len(ranked),
			AvailableRacks:         len(racks),
			AvailableZones:         len(zones),
			Violations:             violations,
		}
	}
	return result, nil
}

func findFeasibleSet(ranked []RankedNode, target int, c ReplicaConstraints) ([]RankedNode, bool) {
	selected := make([]RankedNode, 0, target)
	rackCounts := make(map[string]int)
	zoneCounts := make(map[string]int)
	var search func(start int) bool
	search = func(start int) bool {
		if len(selected) == target {
			return meetsMinima(selected, c)
		}
		needed := target - len(selected)
		if len(ranked)-start < needed || eligibleRemaining(ranked, start, rackCounts, zoneCounts, c) < needed {
			return false
		}
		if possibleGroups(ranked, start, rackCounts, true) < c.MinRacks || possibleGroups(ranked, start, zoneCounts, false) < c.MinZones {
			return false
		}
		last := len(ranked) - needed
		for i := start; i <= last; i++ {
			node := ranked[i].Node
			if exceedsLimit(node.Rack, rackCounts, c.MaxPerRack) || exceedsLimit(node.Zone, zoneCounts, c.MaxPerZone) {
				continue
			}
			selected = append(selected, ranked[i])
			rackCounts[node.Rack]++
			zoneCounts[node.Zone]++
			if search(i + 1) {
				return true
			}
			rackCounts[node.Rack]--
			zoneCounts[node.Zone]--
			selected = selected[:len(selected)-1]
		}
		return false
	}
	if search(0) {
		return append([]RankedNode(nil), selected...), true
	}
	return nil, false
}

func eligibleRemaining(ranked []RankedNode, start int, racks, zones map[string]int, c ReplicaConstraints) int {
	count := 0
	for i := start; i < len(ranked); i++ {
		node := ranked[i].Node
		if !exceedsLimit(node.Rack, racks, c.MaxPerRack) && !exceedsLimit(node.Zone, zones, c.MaxPerZone) {
			count++
		}
	}
	return count
}

func possibleGroups(ranked []RankedNode, start int, selected map[string]int, racks bool) int {
	groups := make(map[string]struct{}, len(selected))
	for group, count := range selected {
		if count > 0 && group != "" {
			groups[group] = struct{}{}
		}
	}
	for i := start; i < len(ranked); i++ {
		group := ranked[i].Node.Zone
		if racks {
			group = ranked[i].Node.Rack
		}
		if group != "" {
			groups[group] = struct{}{}
		}
	}
	return len(groups)
}

func exceedsLimit(group string, counts map[string]int, max int) bool {
	return max > 0 && counts[group] >= max
}

func meetsMinima(selected []RankedNode, c ReplicaConstraints) bool {
	racks, zones := selectedTopology(selected)
	return len(racks) >= c.MinRacks && len(zones) >= c.MinZones
}

func bestEffortSet(ranked []RankedNode, target int, c ReplicaConstraints) []RankedNode {
	selected := make([]RankedNode, 0, target)
	used := make(map[string]bool, target)
	rackCounts := make(map[string]int)
	zoneCounts := make(map[string]int)
	for len(selected) < target {
		choice := -1
		bestDiversity := -1
		needRack, needZone := len(nonemptyGroups(rackCounts)) < c.MinRacks, len(nonemptyGroups(zoneCounts)) < c.MinZones
		// While under a feasible max-per-group bound, prefer a candidate that
		// contributes to either still-unmet diversity rule, then preserve rank.
		for i, candidate := range ranked {
			if used[candidate.Node.ID] || exceedsLimit(candidate.Node.Rack, rackCounts, c.MaxPerRack) || exceedsLimit(candidate.Node.Zone, zoneCounts, c.MaxPerZone) {
				continue
			}
			contribution := 0
			if needRack && candidate.Node.Rack != "" && rackCounts[candidate.Node.Rack] == 0 {
				contribution++
			}
			if needZone && candidate.Node.Zone != "" && zoneCounts[candidate.Node.Zone] == 0 {
				contribution++
			}
			if contribution > bestDiversity {
				choice, bestDiversity = i, contribution
			}
		}
		// A requested count can exceed the sum allowed by a hard max-per-group
		// rule. Fill the remaining slots deterministically and report the exact
		// violations below rather than returning an incomplete replica set.
		if choice < 0 {
			for i, candidate := range ranked {
				if !used[candidate.Node.ID] {
					choice = i
					break
				}
			}
		}
		if choice < 0 {
			break
		}
		candidate := ranked[choice]
		selected = append(selected, candidate)
		used[candidate.Node.ID] = true
		rackCounts[candidate.Node.Rack]++
		zoneCounts[candidate.Node.Zone]++
	}
	return selected
}

func selectionViolations(selected []RankedNode, c ReplicaConstraints) []string {
	violations := make([]string, 0)
	if len(selected) < c.Replicas {
		violations = append(violations, fmt.Sprintf("requested %d replicas but selected %d", c.Replicas, len(selected)))
	}
	racks, zones := selectedTopology(selected)
	if len(racks) < c.MinRacks {
		violations = append(violations, fmt.Sprintf("requires at least %d racks but selection spans %d", c.MinRacks, len(racks)))
	}
	if len(zones) < c.MinZones {
		violations = append(violations, fmt.Sprintf("requires at least %d zones but selection spans %d", c.MinZones, len(zones)))
	}
	if c.MaxPerRack > 0 {
		for _, group := range sortedOverLimit(selected, true, c.MaxPerRack) {
			violations = append(violations, fmt.Sprintf("rack %q has %d replicas; maximum is %d", group.name, group.count, c.MaxPerRack))
		}
	}
	if c.MaxPerZone > 0 {
		for _, group := range sortedOverLimit(selected, false, c.MaxPerZone) {
			violations = append(violations, fmt.Sprintf("zone %q has %d replicas; maximum is %d", group.name, group.count, c.MaxPerZone))
		}
	}
	return violations
}

type overLimitGroup struct {
	name  string
	count int
}

func sortedOverLimit(selected []RankedNode, racks bool, max int) []overLimitGroup {
	counts := make(map[string]int)
	for _, candidate := range selected {
		group := candidate.Node.Zone
		if racks {
			group = candidate.Node.Rack
		}
		counts[group]++
	}
	groups := make([]overLimitGroup, 0)
	for name, count := range counts {
		if count > max {
			groups = append(groups, overLimitGroup{name: name, count: count})
		}
	}
	sort.Slice(groups, func(i, j int) bool { return groups[i].name < groups[j].name })
	return groups
}

func selectedTopology(selected []RankedNode) (map[string]struct{}, map[string]struct{}) {
	tracks, zones := make(map[string]struct{}), make(map[string]struct{})
	for _, candidate := range selected {
		if candidate.Node.Rack != "" {
			tracks[candidate.Node.Rack] = struct{}{}
		}
		if candidate.Node.Zone != "" {
			zones[candidate.Node.Zone] = struct{}{}
		}
	}
	return tracks, zones
}

func topologyAvailability(nodes []Node) (map[string]struct{}, map[string]struct{}) {
	tracks, zones := make(map[string]struct{}), make(map[string]struct{})
	for _, node := range nodes {
		if node.Rack != "" {
			tracks[node.Rack] = struct{}{}
		}
		if node.Zone != "" {
			zones[node.Zone] = struct{}{}
		}
	}
	return tracks, zones
}

func nonemptyGroups(counts map[string]int) map[string]struct{} {
	groups := make(map[string]struct{})
	for group, count := range counts {
		if group != "" && count > 0 {
			groups[group] = struct{}{}
		}
	}
	return groups
}
