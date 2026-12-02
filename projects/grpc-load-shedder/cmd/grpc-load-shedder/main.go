package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"os"

	shedder "github.com/zhyzx35607/ai-infra-foundry/projects/grpc-load-shedder"
)

func main() {
	tracePath := flag.String("trace", "", "version 1 JSONL arrival trace")
	flag.Parse()
	if *tracePath == "" {
		fatal(fmt.Errorf("-trace is required"))
	}
	f, err := os.Open(*tracePath)
	fatal(err)
	defer f.Close()
	trace, err := shedder.ReadTrace(f)
	fatal(err)
	policies := []struct {
		name string
		cfg  shedder.Config
	}{
		{"balanced", shedder.Config{Capacity: 4, QueueCapacity: 64, MaxTenants: 128, MaxOutstandingPerTenant: 24, MaxQueuedPerTenant: 12, PressureThreshold: .75}},
		{"latency_first", shedder.Config{Capacity: 4, QueueCapacity: 24, MaxTenants: 128, MaxOutstandingPerTenant: 12, MaxQueuedPerTenant: 4, PressureThreshold: .5, MinSlack: 5}},
	}
	results := make([]shedder.Summary, 0, len(policies))
	for _, p := range policies {
		s, e := shedder.Replay(p.name, p.cfg, trace)
		fatal(e)
		results = append(results, s)
	}
	out, err := json.MarshalIndent(results, "", "  ")
	fatal(err)
	fmt.Println(string(out))
}
func fatal(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
