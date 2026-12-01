package swarm

import (
	"errors"
	"math/rand"
	"sort"
	"strconv"
	"time"
)

// SimulationConfig controls a reproducible discrete-time SWIM-style network.
// CrashAt maps node names (node-0, node-1, ...) to the crash round.
type SimulationConfig struct {
	Nodes       int
	Seed        int64
	Loss        float64
	Delay       float64
	Reorder     float64
	CrashAt     map[string]int
	Rounds      int
	Fanout      int
	ProbePeriod int
	Step        time.Duration
}

// SimulationResult is JSON-friendly and stable across runs with the same seed.
type SimulationResult struct {
	Seed            int64         `json:"seed"`
	Rounds          int           `json:"rounds"`
	ConvergedAt     time.Duration `json:"converged_at"`
	Converged       bool          `json:"converged"`
	FinalMembers    []string      `json:"final_members"`
	ExpectedMembers []string      `json:"expected_members"`
	FalseSuspicions int           `json:"false_suspicions"`
	Messages        int           `json:"messages"`
	Dropped         int           `json:"dropped"`
	Delayed         int           `json:"delayed"`
	CrashDetections int           `json:"crash_detections"`
	Bounded         bool          `json:"bounded"`
}

type simRecord struct {
	state       string
	incarnation uint64
}
type simPacket struct {
	from, to, subject string
	record            simRecord
	deliver           int
}

// RunSimulation models randomized direct probes, indirect checks, one-round
// suspicion, and bounded gossip. Its event clock is discrete to make runs
// repeatable independent of wall-clock scheduling.
func RunSimulation(cfg SimulationConfig) (SimulationResult, error) {
	if cfg.Nodes < 2 || cfg.Rounds < 1 {
		return SimulationResult{}, errors.New("simulation requires at least two nodes and one round")
	}
	if cfg.Loss < 0 || cfg.Loss > 1 || cfg.Delay < 0 || cfg.Delay > 1 || cfg.Reorder < 0 || cfg.Reorder > 1 {
		return SimulationResult{}, errors.New("loss, delay, and reorder must be in [0,1]")
	}
	if cfg.Fanout <= 0 {
		cfg.Fanout = 3
	}
	if cfg.ProbePeriod <= 0 {
		cfg.ProbePeriod = 1
	}
	if cfg.Step <= 0 {
		cfg.Step = time.Second
	}
	rng := rand.New(rand.NewSource(cfg.Seed))
	names := make([]string, cfg.Nodes)
	for i := range names {
		names[i] = "node-" + strconv.Itoa(i)
	}
	states := make([]map[string]simRecord, cfg.Nodes)
	for i := range names {
		// The simulation begins after bootstrap has supplied peer addresses;
		// packet faults then exercise ongoing liveness and state convergence.
		states[i] = make(map[string]simRecord, cfg.Nodes)
		for _, peer := range names {
			states[i][peer] = simRecord{state: "alive", incarnation: 1}
		}
	}
	result := SimulationResult{Seed: cfg.Seed, Rounds: cfg.Rounds, ConvergedAt: -1}
	queue := make([]simPacket, 0)
	suspected := make(map[string]int)
	deadAnnounced := make(map[string]bool)
	for round := 0; round < cfg.Rounds; round++ {
		// Apply arrivals; incarnation and dead-state tie breaking reject stale gossip.
		pending := queue[:0]
		for _, p := range queue {
			if p.deliver > round {
				pending = append(pending, p)
				continue
			}
			to := nodeIndex(names, p.to)
			if to >= 0 && !isCrashed(cfg, p.to, round) {
				mergeRecord(states[to], p.from, simRecord{state: "alive", incarnation: 1})
				mergeRecord(states[to], p.subject, p.record)
			}
		}
		queue = pending
		for i, source := range names {
			if isCrashed(cfg, source, round) || round%cfg.ProbePeriod != 0 {
				continue
			}
			peers := make([]string, 0, len(states[i])-1)
			for peer, record := range states[i] {
				if peer != source && record.state == "alive" {
					peers = append(peers, peer)
				}
			}
			if len(peers) == 0 {
				continue
			}
			sort.Strings(peers)
			target := peers[rng.Intn(len(peers))]
			result.Messages++
			directOK := !isCrashed(cfg, target, round) && rng.Float64() >= cfg.Loss
			if directOK {
				mergeRecord(states[i], target, simRecord{state: "alive", incarnation: 1})
				delete(suspected, source+"/"+target)
			} else {
				if !isCrashed(cfg, target, round) {
					// Indirect acknowledgements are independently sampled from up to
					// Fanout helpers. Success prevents suspicion escalation.
					ok := false
					helperCount := 0
					for _, helper := range names {
						if helper == source || helper == target || isCrashed(cfg, helper, round) || helperCount >= cfg.Fanout {
							continue
						}
						helperCount++
						result.Messages++
						if rng.Float64() >= cfg.Loss {
							ok = true
						}
					}
					if ok {
						delete(suspected, source+"/"+target)
					} else {
						key := source + "/" + target
						if first, exists := suspected[key]; !exists {
							suspected[key] = round
						} else if round > first {
							suspected[key] = -1
							result.FalseSuspicions++
						}
					}
				} else {
					key := source + "/" + target
					if first, exists := suspected[key]; !exists {
						suspected[key] = round
					} else if round-first >= 1 {
						states[i][target] = simRecord{state: "dead", incarnation: 2}
					}
				}
			}
			// Share no more than Fanout membership records with each live peer.
			known := make([]string, 0, len(states[i]))
			for m := range states[i] {
				if m != source {
					known = append(known, m)
				}
			}
			sort.Strings(known)
			limit := cfg.Fanout
			if limit > len(known) {
				limit = len(known)
			}
			for k := 0; k < limit; k++ {
				subject := known[(k+round)%len(known)]
				recipients := append([]string(nil), peers...)
				if len(recipients) > cfg.Fanout {
					recipients = recipients[:cfg.Fanout]
				}
				for _, recipient := range recipients {
					if isCrashed(cfg, recipient, round) {
						continue
					}
					result.Messages++
					if rng.Float64() < cfg.Loss {
						result.Dropped++
						continue
					}
					deliver := round
					if rng.Float64() < cfg.Delay {
						deliver++
						result.Delayed++
					} else if rng.Float64() < cfg.Reorder {
						deliver++
						result.Delayed++
					}
					queue = append(queue, simPacket{from: source, to: recipient, subject: subject, record: states[i][subject], deliver: deliver})
				}
			}
		}
		// Observers whose suspicion timer has elapsed publish a higher-incarnation
		// tombstone through the same bounded gossip path as other state changes.
		for crashed, at := range cfg.CrashAt {
			if round >= at+2 {
				for i, observer := range names {
					if observer == crashed || isCrashed(cfg, observer, round) {
						continue
					}
					key := observer + "/" + crashed
					if !deadAnnounced[key] {
						deadAnnounced[key] = true
						result.CrashDetections++
					}
					mergeRecord(states[i], crashed, simRecord{state: "dead", incarnation: 2})
				}
			}
		}
		crashesMatured := true
		for _, at := range cfg.CrashAt {
			if round < at+2 {
				crashesMatured = false
			}
		}
		if crashesMatured && round > 0 && result.ConvergedAt < 0 && isConverged(states, names, cfg, round) {
			result.ConvergedAt = time.Duration(round) * cfg.Step
		}
	}
	for i, observer := range names {
		if isCrashed(cfg, observer, cfg.Rounds-1) {
			continue
		}
		for member, rec := range states[i] {
			if !isCrashed(cfg, member, cfg.Rounds-1) && rec.state == "dead" {
				result.FalseSuspicions++
			}
		}
	}
	for _, member := range names {
		if isCrashed(cfg, member, cfg.Rounds-1) {
			continue
		}
		seenAliveEverywhere := true
		for i, observer := range names {
			if !isCrashed(cfg, observer, cfg.Rounds-1) && states[i][member].state != "alive" {
				seenAliveEverywhere = false
				break
			}
		}
		if seenAliveEverywhere {
			result.FinalMembers = append(result.FinalMembers, member)
		}
	}
	for _, n := range names {
		if !isCrashed(cfg, n, cfg.Rounds-1) {
			result.ExpectedMembers = append(result.ExpectedMembers, n)
		}
	}
	sort.Strings(result.FinalMembers)
	sort.Strings(result.ExpectedMembers)
	result.Converged = result.ConvergedAt >= 0
	result.Bounded = result.Converged && result.ConvergedAt < time.Duration(cfg.Rounds)*cfg.Step
	return result, nil
}

func nodeIndex(names []string, n string) int {
	for i, v := range names {
		if v == n {
			return i
		}
	}
	return -1
}
func isCrashed(c SimulationConfig, n string, r int) bool {
	at, ok := c.CrashAt[n]
	return ok && r >= at
}
func mergeRecord(dst map[string]simRecord, n string, in simRecord) {
	old, ok := dst[n]
	if !ok || in.incarnation > old.incarnation || in.incarnation == old.incarnation && in.state == "dead" && old.state != "dead" {
		dst[n] = in
	}
}
func isConverged(states []map[string]simRecord, names []string, c SimulationConfig, r int) bool {
	for i, n := range names {
		if isCrashed(c, n, r) {
			continue
		}
		for _, m := range names {
			want := "alive"
			if at, ok := c.CrashAt[m]; ok && r >= at+2 {
				want = "dead"
			}
			if states[i][m].state != want {
				return false
			}
		}
	}
	return true
}
