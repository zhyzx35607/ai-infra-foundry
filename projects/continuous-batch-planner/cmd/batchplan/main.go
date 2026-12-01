package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"math/rand"
	"os"

	"continuous-batch-planner"
)

func main() {
	input := flag.String("input", "", "versioned workload JSONL file; omit to generate a seeded workload")
	seed := flag.Int64("seed", 1, "synthetic workload seed")
	n := flag.Int("requests", 100, "synthetic request count")
	policy := flag.String("policy", "both", "fifo, deadline, or both")
	tokens := flag.Int("token-budget", 4096, "batch token budget")
	sequences := flag.Int("sequence-budget", 16, "batch sequence budget")
	wait := flag.Int64("batch-wait-ms", 5, "maximum idle batch formation window")
	flag.Parse()
	var w planner.Workload
	var err error
	if *input != "" {
		f, e := os.Open(*input)
		if e != nil {
			fail(e)
		}
		w, err = planner.ReadJSONL(f, 1<<20, 1_000_000)
		_ = f.Close()
	} else {
		w = synthetic(*seed, *n)
	}
	if err != nil {
		fail(err)
	}
	policies := []planner.Policy{planner.FIFO, planner.DeadlineAware}
	if *policy == "fifo" {
		policies = []planner.Policy{planner.FIFO}
	} else if *policy == "deadline" {
		policies = []planner.Policy{planner.DeadlineAware}
	} else if *policy != "both" {
		fail(fmt.Errorf("unknown policy %q", *policy))
	}
	enc := json.NewEncoder(os.Stdout)
	for _, p := range policies {
		s, e := planner.Simulate(w, planner.Config{TokenBudget: *tokens, SequenceBudget: *sequences, BatchWaitMS: *wait, Policy: p})
		if e != nil {
			fail(e)
		}
		if e := enc.Encode(s); e != nil {
			fail(e)
		}
	}
}

func synthetic(seed int64, n int) planner.Workload {
	if n < 0 || n > 1_000_000 {
		fail(fmt.Errorf("requests must be between 0 and 1000000"))
	}
	r := rand.New(rand.NewSource(seed))
	w := planner.Workload{Version: planner.WorkloadVersion, Requests: make([]planner.Request, 0, n)}
	for i := 0; i < n; i++ {
		arrival := int64(i*2 + r.Intn(3))
		prompt := 64 + r.Intn(1985)
		decode := 16 + r.Intn(241)
		slack := int64(50 + r.Intn(1000))
		w.Requests = append(w.Requests, planner.Request{ID: fmt.Sprintf("req-%06d", i), Arrival: arrival, PromptTokens: prompt, DecodeTokens: decode, Deadline: arrival + slack})
	}
	return w
}
func fail(err error) { fmt.Fprintln(os.Stderr, err); os.Exit(2) }
