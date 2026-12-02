package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"os"

	gc "github.com/zhyzx35607/ai-infra-foundry/projects/go-gc-pacing-simulator"
)

type Scenario struct {
	Config   gc.Config   `json:"config"`
	Workload gc.Workload `json:"workload"`
}
type Output struct {
	Scenario Scenario  `json:"scenario"`
	Result   gc.Result `json:"result"`
}

func main() {
	input := flag.String("input", "-", "scenario JSON file, or - for stdin")
	flag.Parse()
	var r io.Reader = os.Stdin
	if *input != "-" {
		f, err := os.Open(*input)
		if err != nil {
			fail(err)
		}
		defer f.Close()
		r = f
	}
	var s Scenario
	dec := json.NewDecoder(r)
	dec.DisallowUnknownFields()
	if err := dec.Decode(&s); err != nil {
		fail(err)
	}
	var extra any
	if err := dec.Decode(&extra); err != io.EOF {
		fail(fmt.Errorf("unexpected trailing JSON data"))
	}
	result, err := gc.Simulate(s.Config, s.Workload)
	if err != nil {
		fail(err)
	}
	enc := json.NewEncoder(os.Stdout)
	enc.SetIndent("", "  ")
	if err := enc.Encode(Output{s, result}); err != nil {
		fail(err)
	}
}
func fail(err error) { fmt.Fprintln(os.Stderr, "gc-pacing:", err); os.Exit(2) }
