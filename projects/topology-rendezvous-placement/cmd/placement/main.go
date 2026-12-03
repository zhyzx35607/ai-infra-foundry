package main

import (
	"bufio"
	"errors"
	"flag"
	"fmt"
	"io"
	"math"
	"os"
	"sort"
	"strconv"
	"strings"

	"topology-rendezvous-placement"
)

func main() {
	if err := run(os.Args[1:], os.Stdout); err != nil {
		fmt.Fprintln(os.Stderr, "placement:", err)
		os.Exit(2)
	}
}

func run(args []string, out io.Writer) error {
	if len(args) == 0 || args[0] == "help" || args[0] == "--help" || args[0] == "-h" {
		printUsage(out)
		return nil
	}
	switch args[0] {
	case "place":
		return runPlace(args[1:], out)
	case "rebalance":
		return runRebalance(args[1:], out)
	case "simulate":
		return runSimulate(args[1:], out)
	case "verify":
		return runVerify(args[1:], out)
	default:
		return fmt.Errorf("unknown command %q (run placement help)", args[0])
	}
}

func printUsage(w io.Writer) {
	fmt.Fprintln(w, `Topology-aware weighted rendezvous placement

Commands:
  place      show stable preferred placements or a capacity-aware batch plan
  rebalance  compare capacity-aware plans across membership snapshots
  simulate  generate keys and report placement, load, replicas, and capacity
  verify    run statistical and topology invariants

Node records are semicolon-separated: id|weight|rack|zone|capacity.
Keys come from --key-file or are generated with --count / --keys.`)
}

type commonFlags struct {
	seed    uint64
	keys    int
	keyFile string
}

func addCommonFlags(fs *flag.FlagSet, c *commonFlags, keyCountName string, defaultKeys int) {
	fs.Uint64Var(&c.seed, "seed", 7319, "deterministic placement seed")
	fs.IntVar(&c.keys, keyCountName, defaultKeys, "number of generated keys")
	fs.StringVar(&c.keyFile, "key-file", "", "read one key per line from this file")
}

func runPlace(args []string, out io.Writer) error {
	fs := flag.NewFlagSet("place", flag.ContinueOnError)
	fs.SetOutput(io.Discard)
	var common commonFlags
	addCommonFlags(fs, &common, "count", 100)
	nodeSpec := fs.String("nodes", "n1|1|rack-a|zone-a|", "semicolon-separated node records")
	capacityAware := fs.Bool("capacity-aware", false, "use the explicit hard-capacity batch planner")
	replicas := fs.Int("replicas", 1, "replicas to select for each key")
	minRacks := fs.Int("min-racks", 1, "minimum distinct racks among replicas")
	minZones := fs.Int("min-zones", 1, "minimum distinct zones among replicas")
	maxPerRack := fs.Int("max-per-rack", 0, "maximum replicas per rack (0 means unlimited)")
	maxPerZone := fs.Int("max-per-zone", 0, "maximum replicas per zone (0 means unlimited)")
	if err := fs.Parse(args); err != nil {
		return err
	}
	if fs.NArg() != 0 {
		return fmt.Errorf("unexpected arguments: %s", strings.Join(fs.Args(), " "))
	}
	keys, err := loadKeys(common.keyFile, common.keys)
	if err != nil {
		return err
	}
	nodes, err := parseNodes(*nodeSpec, len(keys))
	if err != nil {
		return err
	}
	if *replicas < 1 || *replicas > len(nodes) {
		return fmt.Errorf("replicas must be between 1 and the node count (%d)", len(nodes))
	}
	if *capacityAware && *replicas != 1 {
		return errors.New("--capacity-aware plans one placement per key; omit --replicas or set --replicas=1")
	}
	if *capacityAware {
		plan, err := placement.PlanBatch(keys, nodes, common.seed)
		if err != nil {
			return err
		}
		fmt.Fprintf(out, "capacity-aware placement: %d keys, %d assigned, %d overflow\n", len(keys), len(plan.Placements), len(plan.Overflow))
		printLoads(out, nodes, plan.Loads, len(plan.Placements))
		printCapacity(out, plan)
		for _, p := range plan.Placements {
			fmt.Fprintf(out, "%s -> %s (rank %d, race %.9g)\n", p.Key, p.NodeID, p.Rank, p.Score)
		}
		for _, overflow := range plan.Overflow {
			fmt.Fprintf(out, "overflow %s: %s; candidates=%s\n", overflow.Key, overflow.Reason, strings.Join(overflow.RankedCandidates, ","))
		}
		return nil
	}

	constraints := placement.ReplicaConstraints{
		Replicas: *replicas, MinRacks: *minRacks, MinZones: *minZones,
		MaxPerRack: *maxPerRack, MaxPerZone: *maxPerZone,
	}
	loads := make(map[string]int, len(nodes))
	var rackTotal, zoneTotal float64
	var infeasible int
	for _, key := range keys {
		selected, err := placement.SelectReplicas(key, nodes, common.seed, constraints)
		if err != nil {
			return err
		}
		seenRacks, seenZones := make(map[string]struct{}), make(map[string]struct{})
		ids := make([]string, 0, len(selected.Replicas))
		for _, ranked := range selected.Replicas {
			ids = append(ids, ranked.Node.ID)
			loads[ranked.Node.ID]++
			seenRacks[ranked.Node.Rack] = struct{}{}
			seenZones[ranked.Node.Zone] = struct{}{}
		}
		rackTotal += float64(len(seenRacks))
		zoneTotal += float64(len(seenZones))
		if selected.Infeasibility != nil {
			infeasible++
			fmt.Fprintf(out, "%s -> [%s] infeasible: %+v\n", key, strings.Join(ids, ","), *selected.Infeasibility)
		} else {
			fmt.Fprintf(out, "%s -> [%s]\n", key, strings.Join(ids, ","))
		}
	}
	fmt.Fprintf(out, "replicas: %d keys, requested=%d, infeasible=%d, average distinct racks=%.3f zones=%.3f\n", len(keys), *replicas, infeasible, average(rackTotal, len(keys)), average(zoneTotal, len(keys)))
	printLoads(out, nodes, loads, len(keys)**replicas)
	return nil
}

func runRebalance(args []string, out io.Writer) error {
	fs := flag.NewFlagSet("rebalance", flag.ContinueOnError)
	fs.SetOutput(io.Discard)
	var common commonFlags
	addCommonFlags(fs, &common, "count", 100)
	oldSpec := fs.String("old-nodes", "", "old membership snapshot")
	newSpec := fs.String("new-nodes", "", "new membership snapshot")
	if err := fs.Parse(args); err != nil {
		return err
	}
	if *oldSpec == "" || *newSpec == "" {
		return errors.New("rebalance requires --old-nodes and --new-nodes")
	}
	keys, err := loadKeys(common.keyFile, common.keys)
	if err != nil {
		return err
	}
	oldNodes, err := parseNodes(*oldSpec, len(keys))
	if err != nil {
		return fmt.Errorf("old membership: %w", err)
	}
	newNodes, err := parseNodes(*newSpec, len(keys))
	if err != nil {
		return fmt.Errorf("new membership: %w", err)
	}
	plan, err := placement.PlanMigration(keys, oldNodes, newNodes, common.seed)
	if err != nil {
		return err
	}
	fmt.Fprintf(out, "migration: %d keys, %d moved, %d old overflow, %d new overflow\n", len(keys), len(plan.Moves), len(plan.Old.Overflow), len(plan.New.Overflow))
	fmt.Fprintln(out, "old load:")
	printLoads(out, oldNodes, plan.Old.Loads, len(plan.Old.Placements))
	fmt.Fprintln(out, "new load:")
	printLoads(out, newNodes, plan.New.Loads, len(plan.New.Placements))
	printCapacity(out, plan.Old)
	printCapacity(out, plan.New)
	for _, move := range plan.Moves {
		fmt.Fprintf(out, "%s: %s -> %s\n", move.Key, move.From, move.To)
	}
	return nil
}

func runSimulate(args []string, out io.Writer) error {
	fs := flag.NewFlagSet("simulate", flag.ContinueOnError)
	fs.SetOutput(io.Discard)
	var common commonFlags
	addCommonFlags(fs, &common, "keys", 10000)
	nodeCount := fs.Int("nodes", 32, "number of generated nodes")
	replicaCount := fs.Int("replicas", 3, "replicas per key for diversity report")
	capacityFactor := fs.Float64("capacity-factor", 1.25, "capacity multiplier over weighted expected load")
	if err := fs.Parse(args); err != nil {
		return err
	}
	if fs.NArg() != 0 {
		return fmt.Errorf("unexpected arguments: %s", strings.Join(fs.Args(), " "))
	}
	if *nodeCount < 1 || *replicaCount < 1 || *replicaCount > *nodeCount || *capacityFactor <= 0 || math.IsNaN(*capacityFactor) || math.IsInf(*capacityFactor, 0) {
		return errors.New("nodes and replicas must be positive, replicas cannot exceed nodes, and capacity-factor must be finite and positive")
	}
	keys, err := loadKeys(common.keyFile, common.keys)
	if err != nil {
		return err
	}
	nodes := generatedNodes(*nodeCount, len(keys), *capacityFactor)
	preferred, err := preferredLoads(keys, nodes, common.seed)
	if err != nil {
		return err
	}
	fmt.Fprintf(out, "preferred placement: %d keys\n", len(keys))
	printLoads(out, nodes, preferred, len(keys))
	plan, err := placement.PlanBatch(keys, nodes, common.seed)
	if err != nil {
		return err
	}
	fmt.Fprintf(out, "capacity-aware batch: %d assigned, %d overflow\n", len(plan.Placements), len(plan.Overflow))
	printLoads(out, nodes, plan.Loads, len(plan.Placements))
	printCapacity(out, plan)
	constraints := placement.ReplicaConstraints{Replicas: *replicaCount, MinRacks: minInt(*replicaCount, 3), MinZones: minInt(*replicaCount, 3)}
	var racks, zones float64
	var infeasible int
	for _, key := range keys {
		selection, err := placement.SelectReplicas(key, nodes, common.seed, constraints)
		if err != nil {
			return err
		}
		if selection.Infeasibility != nil {
			infeasible++
		}
		r, z := map[string]bool{}, map[string]bool{}
		for _, replica := range selection.Replicas {
			r[replica.Node.Rack] = true
			z[replica.Node.Zone] = true
		}
		racks += float64(len(r))
		zones += float64(len(z))
	}
	fmt.Fprintf(out, "replica diversity: %d keys x %d replicas, infeasible=%d, average distinct racks=%.3f zones=%.3f\n", len(keys), *replicaCount, infeasible, average(racks, len(keys)), average(zones, len(keys)))
	return nil
}

func runVerify(args []string, out io.Writer) error {
	fs := flag.NewFlagSet("verify", flag.ContinueOnError)
	fs.SetOutput(io.Discard)
	var common commonFlags
	addCommonFlags(fs, &common, "keys", 100000)
	nodeCount := fs.Int("nodes", 32, "number of generated nodes")
	checkWeighted := fs.Bool("check-weighted-balance", false, "check observed load against weighted expectation")
	checkTopology := fs.Bool("check-topology", false, "check three-way rack and zone diversity")
	checkRemoval := fs.Bool("check-removal-stability", false, "check that removing a node only moves its keys")
	if err := fs.Parse(args); err != nil {
		return err
	}
	if fs.NArg() != 0 {
		return fmt.Errorf("unexpected arguments: %s", strings.Join(fs.Args(), " "))
	}
	if common.keyFile != "" {
		return errors.New("verify uses generated keys; --key-file is not supported")
	}
	if common.keys < 1 || *nodeCount < 3 {
		return errors.New("verify requires at least one key and three nodes")
	}
	keys := generatedKeys(common.keys)
	nodes := generatedNodes(*nodeCount, common.keys, 2)
	checksRequested := *checkWeighted || *checkTopology || *checkRemoval
	if !checksRequested {
		*checkWeighted, *checkTopology, *checkRemoval = true, true, true
	}
	failed := false
	if *checkWeighted {
		loads, err := preferredLoads(keys, nodes, common.seed)
		if err != nil {
			return err
		}
		chiSquare, maxDeviation := weightedBalance(nodes, loads, common.keys)
		ok := chiSquare < float64(*nodeCount)*3.0 && maxDeviation < 5.5
		fmt.Fprintf(out, "weighted balance: chi-square=%.3f max-deviation=%.3f sigma: %s\n", chiSquare, maxDeviation, passFail(ok))
		printLoads(out, nodes, loads, common.keys)
		failed = failed || !ok
	}
	if *checkTopology {
		constraints := placement.ReplicaConstraints{Replicas: 3, MinRacks: 3, MinZones: 3}
		bad := 0
		for _, key := range keys {
			selection, err := placement.SelectReplicas(key, nodes, common.seed, constraints)
			if err != nil {
				return err
			}
			if selection.Infeasibility != nil {
				bad++
			}
		}
		ok := bad == 0
		fmt.Fprintf(out, "topology diversity: %d keys with three distinct racks and zones, infeasible=%d: %s\n", common.keys, bad, passFail(ok))
		failed = failed || !ok
	}
	if *checkRemoval {
		moved, unexpected, err := checkRemovalStability(keys, nodes, common.seed)
		if err != nil {
			return err
		}
		ok := unexpected == 0
		fmt.Fprintf(out, "removal stability: %d keys moved after removing one node, unexpected moves=%d: %s\n", moved, unexpected, passFail(ok))
		failed = failed || !ok
	}
	if failed {
		return errors.New("one or more requested verification checks failed")
	}
	fmt.Fprintln(out, "verification passed")
	return nil
}

func parseNodes(spec string, defaultCapacity int) ([]placement.Node, error) {
	if strings.TrimSpace(spec) == "" {
		return nil, errors.New("node list is empty")
	}
	records := strings.Split(spec, ";")
	nodes := make([]placement.Node, 0, len(records))
	for i, record := range records {
		fields := strings.Split(strings.TrimSpace(record), "|")
		if len(fields) < 1 || len(fields) > 5 || strings.TrimSpace(fields[0]) == "" {
			return nil, fmt.Errorf("node record %d must be id|weight|rack|zone|capacity", i+1)
		}
		if len(fields) < 2 || strings.TrimSpace(fields[1]) == "" {
			return nil, fmt.Errorf("node record %d is missing weight", i+1)
		}
		weight, err := strconv.ParseFloat(strings.TrimSpace(fields[1]), 64)
		if err != nil {
			return nil, fmt.Errorf("node record %d weight: %w", i+1, err)
		}
		node := placement.Node{ID: strings.TrimSpace(fields[0]), Weight: weight, Capacity: defaultCapacity}
		if len(fields) > 2 {
			node.Rack = strings.TrimSpace(fields[2])
		}
		if len(fields) > 3 {
			node.Zone = strings.TrimSpace(fields[3])
		}
		if len(fields) > 4 && strings.TrimSpace(fields[4]) != "" {
			node.Capacity, err = strconv.Atoi(strings.TrimSpace(fields[4]))
			if err != nil || node.Capacity < 0 {
				return nil, fmt.Errorf("node record %d capacity must be a nonnegative integer", i+1)
			}
		}
		if node.Rack == "" {
			node.Rack = "rack-unknown"
		}
		if node.Zone == "" {
			node.Zone = "zone-unknown"
		}
		nodes = append(nodes, node)
	}
	return nodes, nil
}

func loadKeys(file string, count int) ([]string, error) {
	if file == "" {
		if count < 0 {
			return nil, errors.New("key count cannot be negative")
		}
		return generatedKeys(count), nil
	}
	f, err := os.Open(file)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	var keys []string
	scanner := bufio.NewScanner(f)
	scanner.Buffer(make([]byte, 4096), 4*1024*1024)
	for scanner.Scan() {
		keys = append(keys, scanner.Text())
	}
	if err := scanner.Err(); err != nil {
		return nil, err
	}
	return keys, nil
}

func generatedKeys(count int) []string {
	keys := make([]string, count)
	for i := range keys {
		keys[i] = fmt.Sprintf("key-%08d", i)
	}
	return keys
}

func generatedNodes(count, keyCount int, capacityFactor float64) []placement.Node {
	nodes := make([]placement.Node, count)
	for i := range nodes {
		weight := 1.0
		capacity := keyCount
		if capacityFactor > 0 {
			capacity = int(math.Ceil(float64(keyCount) * capacityFactor / float64(count)))
		}
		nodes[i] = placement.Node{
			ID: fmt.Sprintf("node-%02d", i), Weight: weight,
			Rack:     fmt.Sprintf("rack-%02d", i%minInt(count, 8)),
			Zone:     fmt.Sprintf("zone-%02d", i%minInt(count, 4)),
			Capacity: capacity,
		}
	}
	return nodes
}

func preferredLoads(keys []string, nodes []placement.Node, seed uint64) (map[string]int, error) {
	loads := make(map[string]int, len(nodes))
	for _, key := range keys {
		ranking, err := placement.Rank(key, nodes, seed)
		if err != nil {
			return nil, err
		}
		if len(ranking) == 0 {
			return nil, errors.New("cannot place key without nodes")
		}
		loads[ranking[0].Node.ID]++
	}
	return loads, nil
}

func printLoads(w io.Writer, nodes []placement.Node, loads map[string]int, total int) {
	weightTotal := 0.0
	for _, node := range nodes {
		weightTotal += node.Weight
	}
	ordered := append([]placement.Node(nil), nodes...)
	sort.Slice(ordered, func(i, j int) bool { return ordered[i].ID < ordered[j].ID })
	fmt.Fprintln(w, "weighted load:")
	for _, node := range ordered {
		actual := loads[node.ID]
		expected := 0.0
		if weightTotal > 0 {
			expected = float64(total) * node.Weight / weightTotal
		}
		ratio := 0.0
		if expected > 0 {
			ratio = float64(actual) / expected
		}
		fmt.Fprintf(w, "  %s: %d / %.2f expected (%.4fx, weight %.4g)\n", node.ID, actual, expected, ratio, node.Weight)
	}
}

func printCapacity(w io.Writer, plan placement.BatchPlan) {
	if len(plan.CapacityViolations) == 0 {
		fmt.Fprintln(w, "capacity violations: none")
		return
	}
	fmt.Fprintf(w, "capacity violations: %+v\n", plan.CapacityViolations)
}

func weightedBalance(nodes []placement.Node, loads map[string]int, total int) (float64, float64) {
	weightTotal := 0.0
	for _, node := range nodes {
		weightTotal += node.Weight
	}
	chiSquare, maxDeviation := 0.0, 0.0
	for _, node := range nodes {
		expected := float64(total) * node.Weight / weightTotal
		if expected == 0 {
			continue
		}
		delta := float64(loads[node.ID]) - expected
		chiSquare += delta * delta / expected
		z := math.Abs(delta) / math.Sqrt(expected)
		if z > maxDeviation {
			maxDeviation = z
		}
	}
	return chiSquare, maxDeviation
}

func checkRemovalStability(keys []string, nodes []placement.Node, seed uint64) (moved, unexpected int, err error) {
	if len(nodes) < 2 {
		return 0, 0, errors.New("removal stability requires two or more nodes")
	}
	remaining := append([]placement.Node(nil), nodes[1:]...)
	for _, key := range keys {
		before, err := placement.Rank(key, nodes, seed)
		if err != nil {
			return 0, 0, err
		}
		after, err := placement.Rank(key, remaining, seed)
		if err != nil {
			return 0, 0, err
		}
		if before[0].Node.ID != after[0].Node.ID {
			moved++
			if before[0].Node.ID != nodes[0].ID {
				unexpected++
			}
		}
	}
	return moved, unexpected, nil
}

func average(total float64, count int) float64 {
	if count == 0 {
		return 0
	}
	return total / float64(count)
}

func minInt(a, b int) int {
	if a < b {
		return a
	}
	return b
}

func passFail(ok bool) string {
	if ok {
		return "PASS"
	}
	return "FAIL"
}
