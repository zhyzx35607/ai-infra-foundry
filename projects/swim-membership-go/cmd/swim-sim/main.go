package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"time"

	swim "github.com/zhyzx35607/ai-infra-foundry/projects/swim-membership-go"
)

func main() {
	var config swim.Config
	var duration time.Duration
	flag.IntVar(&config.Nodes, "nodes", 5, "cluster size")
	flag.Int64Var(&config.Seed, "seed", 1, "deterministic random seed")
	flag.StringVar(&config.FailNode, "fail-node", "", "node ID to fail")
	flag.DurationVar(&config.FailAt, "fail-at", 0, "virtual time when the node fails")
	flag.DurationVar(&duration, "duration", 30*time.Second, "virtual simulation duration")
	flag.DurationVar(&config.ProbeInterval, "probe-interval", time.Second, "time between probes")
	flag.DurationVar(&config.ProbeTimeout, "probe-timeout", 500*time.Millisecond, "direct probe timeout")
	flag.DurationVar(&config.IndirectTimeout, "indirect-timeout", 500*time.Millisecond, "indirect probe timeout")
	flag.DurationVar(&config.SuspicionTimeout, "suspicion-timeout", 5*time.Second, "time before suspicion becomes death")
	flag.IntVar(&config.IndirectFanout, "indirect-fanout", 3, "helpers per indirect probe")
	flag.IntVar(&config.GossipFanout, "gossip-fanout", 3, "gossip recipients per dissemination step")
	flag.IntVar(&config.GossipCapacity, "gossip-capacity", 256, "maximum pending gossip records per node")
	flag.Parse()
	config.Duration = duration

	result, err := swim.Run(config)
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(2)
	}
	encoder := json.NewEncoder(os.Stdout)
	encoder.SetIndent("", "  ")
	if err := encoder.Encode(result); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(2)
	}
}
