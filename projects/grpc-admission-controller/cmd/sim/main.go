package main

import (
	"flag"
	"fmt"
	"os"

	admission "github.com/zhyzx35607/ai-infra-foundry/projects/grpc-admission-controller"
)

func main() {
	seed := flag.Int64("seed", 211, "trace seed")
	count := flag.Int("requests", 500, "number of requests")
	flag.Parse()
	trace, err := admission.GenerateTrace(admission.TraceConfig{Seed: *seed, Requests: *count, Tenants: []string{"free", "standard", "premium"}, ArrivalStep: 1, DeadlineSlack: 35, CostMin: 1, CostMax: 12})
	fatal(err)
	base := admission.Config{Capacity: 1, QueueCapacity: 16, DefaultTenantWeight: 1}
	fair := admission.Config{Capacity: 1, QueueCapacity: 16, DefaultTenantWeight: 1, TenantWeights: map[string]int{"free": 1, "standard": 2, "premium": 4}}
	a, err := admission.Simulate("equal", base, trace)
	fatal(err)
	b, err := admission.Simulate("weighted", fair, trace)
	fatal(err)
	a.Seed = *seed
	b.Seed = *seed
	out, err := admission.EncodeResults([]admission.SimulationResult{a, b})
	fatal(err)
	fmt.Println(string(out))
}
func fatal(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
