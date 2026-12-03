package main

import (
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"

	gc "github.com/zhyzx35607/ai-infra-foundry/projects/go-gc-pacing-simulator"
)

const maxSweepRuns = 10000

type Scenario struct {
	Config   gc.Config   `json:"config"`
	Workload gc.Workload `json:"workload"`
}

type Sweep struct {
	AllocationRateMiBs  []float64 `json:"allocation_rate_mib_s,omitempty"`
	GCCPUBudgetFraction []float64 `json:"gc_cpu_budget_fraction,omitempty"`
}

type Input struct {
	Scenario
	Sweep *Sweep `json:"sweep,omitempty"`
}

type Output struct {
	Scenario Scenario  `json:"scenario"`
	Result   gc.Result `json:"result"`
}

type SweepOutput struct {
	Runs []Output `json:"runs"`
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
	if err := run(r, os.Stdout); err != nil {
		fail(err)
	}
}

func run(in io.Reader, out io.Writer) error {
	var input Input
	dec := json.NewDecoder(in)
	dec.DisallowUnknownFields()
	if err := dec.Decode(&input); err != nil {
		return fmt.Errorf("decode scenario: %w", err)
	}
	var extra any
	if err := dec.Decode(&extra); err != io.EOF {
		return errors.New("unexpected trailing JSON data")
	}

	enc := json.NewEncoder(out)
	enc.SetIndent("", "  ")
	if input.Sweep == nil {
		result, err := gc.Simulate(input.Scenario.Config, input.Scenario.Workload)
		if err != nil {
			return err
		}
		return enc.Encode(Output{Scenario: input.Scenario, Result: result})
	}

	runs, err := simulateSweep(input.Scenario, *input.Sweep)
	if err != nil {
		return err
	}
	return enc.Encode(SweepOutput{Runs: runs})
}

func simulateSweep(base Scenario, sweep Sweep) ([]Output, error) {
	allocations := sweep.AllocationRateMiBs
	if allocations == nil {
		allocations = []float64{base.Workload.AllocationRateMBs}
	} else if len(allocations) == 0 {
		return nil, errors.New("sweep allocation_rate_mib_s must not be empty")
	}
	cpuBudgets := sweep.GCCPUBudgetFraction
	if cpuBudgets == nil {
		cpuBudgets = []float64{base.Config.GCPercentCPU}
	} else if len(cpuBudgets) == 0 {
		return nil, errors.New("sweep gc_cpu_budget_fraction must not be empty")
	}
	if len(allocations) > maxSweepRuns/len(cpuBudgets) {
		return nil, fmt.Errorf("sweep has more than %d runs", maxSweepRuns)
	}

	runs := make([]Output, 0, len(allocations)*len(cpuBudgets))
	for _, cpuBudget := range cpuBudgets {
		for _, allocationRate := range allocations {
			scenario := base
			scenario.Config.GCPercentCPU = cpuBudget
			scenario.Workload.AllocationRateMBs = allocationRate
			result, err := gc.Simulate(scenario.Config, scenario.Workload)
			if err != nil {
				return nil, fmt.Errorf("sweep run %d (allocation_rate_mib_s=%g, gc_cpu_budget_fraction=%g): %w", len(runs), allocationRate, cpuBudget, err)
			}
			runs = append(runs, Output{Scenario: scenario, Result: result})
		}
	}
	return runs, nil
}

func fail(err error) { fmt.Fprintln(os.Stderr, "gc-pacing:", err); os.Exit(2) }
