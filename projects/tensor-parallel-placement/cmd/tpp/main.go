package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"os"

	placement "tensor-parallel-placement"
)

type input struct {
	Topology placement.Topology `json:"topology"`
	Workload placement.Workload `json:"workload"`
	Config   placement.Config   `json:"config"`
}

func main() {
	file := flag.String("input", "", "JSON file containing topology, workload, and optional config")
	flag.Parse()
	if *file == "" {
		fmt.Fprintln(os.Stderr, "usage: tpp -input plan.json")
		os.Exit(2)
	}
	f, err := os.Open(*file)
	if err != nil {
		fatal(err)
	}
	defer f.Close()
	dec := json.NewDecoder(io.LimitReader(f, 1<<20))
	dec.DisallowUnknownFields()
	var in input
	if err = dec.Decode(&in); err != nil {
		fatal(err)
	}
	var extra any
	if err = dec.Decode(&extra); err != io.EOF {
		fatal(fmt.Errorf("input must contain one JSON value"))
	}
	result, err := placement.Plan(in.Topology, in.Workload, in.Config)
	if err != nil {
		fatal(err)
	}
	enc := json.NewEncoder(os.Stdout)
	enc.SetIndent("", "  ")
	if err = enc.Encode(result); err != nil {
		fatal(err)
	}
	if !result.Feasible {
		os.Exit(1)
	}
}
func fatal(err error) { fmt.Fprintln(os.Stderr, "tpp:", err); os.Exit(2) }
