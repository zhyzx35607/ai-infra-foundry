package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"

	"model-activation-planner/planner"
)

type input struct {
	Operation string `json:"operation"`
	planner.Model
	DefaultPrecision  uint32 `json:"default_precision_bits,omitempty"`
	MemoryBudgetBytes uint64 `json:"memory_budget_bytes,omitempty"`
}

type output struct {
	Operation   string              `json:"operation"`
	Assumptions map[string]any      `json:"assumptions"`
	Estimate    *planner.Estimate   `json:"estimate,omitempty"`
	Plan        *planner.PlanResult `json:"plan,omitempty"`
}

func run(r io.Reader, w io.Writer) error {
	dec := json.NewDecoder(r)
	dec.DisallowUnknownFields()
	var in input
	if err := dec.Decode(&in); err != nil {
		return fmt.Errorf("decode input: %w", err)
	}
	if err := dec.Decode(new(any)); !errors.Is(err, io.EOF) {
		if err == nil {
			return fmt.Errorf("decode input: multiple JSON values")
		}
		return fmt.Errorf("decode input trailing data: %w", err)
	}
	if in.Operation != "estimate" && in.Operation != "plan" {
		return fmt.Errorf("operation must be estimate or plan")
	}
	out := output{Operation: in.Operation, Assumptions: map[string]any{"hardware_independent": true, "microbatch_applies_to_first_shape_dimension": true, "activation_bytes_include_all_layer_outputs": true, "precision_bits_default": in.DefaultPrecision, "checkpoint_boundary_means_layer_output_retained": true, "planner_memory_model": "retained checkpoint outputs plus current segment outputs; optimizer, parameters, gradients, workspace, and allocator overhead excluded"}}
	if in.Operation == "estimate" {
		e, err := planner.EstimateActivations(in.Model, in.DefaultPrecision)
		if err != nil {
			return err
		}
		out.Estimate = &e
	} else {
		p, err := planner.Plan(in.Model, planner.PlanRequest{MemoryBudgetBytes: in.MemoryBudgetBytes, DefaultPrecision: in.DefaultPrecision})
		if err != nil {
			return err
		}
		out.Plan = &p
	}
	enc := json.NewEncoder(w)
	enc.SetIndent("", "  ")
	return enc.Encode(out)
}

func main() {
	if err := run(os.Stdin, os.Stdout); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(2)
	}
}
