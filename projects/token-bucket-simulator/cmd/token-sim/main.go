package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"os"

	sim "token-bucket-simulator"
)

func main() {
	input := flag.String("input", "-", "JSONL replay input, or - for stdin")
	generate := flag.Int("generate", 0, "generate this many requests instead of reading JSONL")
	seed := flag.Int64("seed", 1, "synthetic workload seed")
	bucket := flag.String("bucket", "default", "synthetic workload bucket")
	maxAt := flag.Int64("max-at", 1_000_000_000, "maximum generated timestamp in nanoseconds")
	maxCost := flag.Int64("max-cost", 4, "maximum generated request cost")
	compare := flag.String("compare", "", "optional second policy JSON file for comparison")
	flag.Parse()
	var policy sim.Policy
	var requests []sim.Request
	var err error
	if *generate > 0 {
		if *input != "-" {
			fatal("-generate cannot be combined with -input")
		}
		policy = sim.Policy{Buckets: []sim.Bucket{{ID: *bucket, Capacity: 10, RefillRate: 5}}}
		requests = sim.Generate(*seed, *generate, *bucket, *maxAt, *maxCost)
	} else {
		var f *os.File
		if *input == "-" {
			f = os.Stdin
		} else {
			f, err = os.Open(*input)
			if err != nil {
				fatal(err.Error())
			}
			defer f.Close()
		}
		policy, requests, err = sim.ReadJSONL(f)
		if err != nil {
			fatal(err.Error())
		}
	}
	result, err := sim.Simulate(policy, requests, sim.Config{})
	if err != nil {
		fatal(err.Error())
	}
	if *compare != "" {
		var other sim.Policy
		f, e := os.Open(*compare)
		if e != nil {
			fatal(e.Error())
		}
		e = json.NewDecoder(f).Decode(&other)
		f.Close()
		if e != nil {
			fatal(e.Error())
		}
		alt, e := sim.Simulate(other, requests, sim.Config{})
		if e != nil {
			fatal(e.Error())
		}
		printJSON(map[string]any{"primary": result, "comparison": alt})
		return
	}
	if err := sim.WriteJSON(os.Stdout, result); err != nil {
		fatal(err.Error())
	}
}
func printJSON(v any) {
	if err := json.NewEncoder(os.Stdout).Encode(v); err != nil {
		fatal(err.Error())
	}
}
func fatal(s string) { fmt.Fprintln(os.Stderr, s); os.Exit(2) }
