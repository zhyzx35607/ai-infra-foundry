// Package gcpacing models the control loop of a concurrent mark-and-sweep collector.
package gcpacing

import (
	"errors"
	"fmt"
	"math"
)

// Workload describes allocation and mutator demand over a fixed simulation interval.
type Workload struct {
	DurationSeconds   float64 `json:"duration_seconds"`
	StepSeconds       float64 `json:"step_seconds"`
	AllocationRateMBs float64 `json:"allocation_rate_mib_s"`
	MutatorCPUCores   float64 `json:"mutator_cpu_cores"`
	LiveFraction      float64 `json:"live_fraction"`
}

// Config controls heap targets and available GC CPU capacity.
type Config struct {
	InitialHeapMiB float64 `json:"initial_heap_mib"`
	HeapGoal       float64 `json:"heap_goal"`
	GOGC           float64 `json:"gogc"`
	CPUCount       float64 `json:"cpu_count"`
	GCPercentCPU   float64 `json:"gc_cpu_budget_fraction"`
	AssistFraction float64 `json:"assist_fraction"`
	SweepMiBPerSec float64 `json:"sweep_mib_s"`
}

// Sample is a state snapshot at a simulation boundary.
type Sample struct {
	TimeSeconds          float64 `json:"time_seconds"`
	HeapMiB              float64 `json:"heap_mib"`
	LiveMiB              float64 `json:"live_mib"`
	GoalMiB              float64 `json:"goal_mib"`
	MarkWorkRemainingMiB float64 `json:"mark_work_remaining_mib"`
	AssistDebtMiB        float64 `json:"assist_debt_mib"`
	GCCPUSeconds         float64 `json:"gc_cpu_seconds"`
	GCActive             bool    `json:"gc_active"`
}

// Metrics summarizes a run.
type Metrics struct {
	DurationSeconds float64 `json:"duration_seconds"`
	AllocatedMiB    float64 `json:"allocated_mib"`
	FinalHeapMiB    float64 `json:"final_heap_mib"`
	PeakHeapMiB     float64 `json:"peak_heap_mib"`
	GCCount         int     `json:"gc_count"`
	GCsPerMinute    float64 `json:"gcs_per_minute"`
	GCCPUSeconds    float64 `json:"gc_cpu_seconds"`
	GCShare         float64 `json:"gc_cpu_share"`
	AssistDebtMiB   float64 `json:"assist_debt_mib"`
	AssistSeconds   float64 `json:"assist_seconds"`
	HeapLimitEvents int     `json:"heap_limit_events"`
}

type Result struct {
	Samples []Sample `json:"samples"`
	Metrics Metrics  `json:"metrics"`
}

func (c Config) Validate() error {
	if !positive(c.InitialHeapMiB) {
		return errors.New("initial_heap_mib must be positive")
	}
	if !finite(c.HeapGoal) || c.HeapGoal <= 0 {
		return errors.New("heap_goal must be positive")
	}
	if !finite(c.GOGC) || c.GOGC < 0 {
		return errors.New("gogc must be non-negative")
	}
	if !positive(c.CPUCount) {
		return errors.New("cpu_count must be positive")
	}
	if !finite(c.GCPercentCPU) || c.GCPercentCPU <= 0 || c.GCPercentCPU > 1 {
		return errors.New("gc_cpu_budget_fraction must be in (0,1]")
	}
	if !finite(c.AssistFraction) || c.AssistFraction < 0 || c.AssistFraction > 1 {
		return errors.New("assist_fraction must be in [0,1]")
	}
	if !positive(c.SweepMiBPerSec) {
		return errors.New("sweep_mib_s must be positive")
	}
	return nil
}
func (w Workload) Validate() error {
	if !positive(w.DurationSeconds) || !positive(w.StepSeconds) || w.StepSeconds > w.DurationSeconds {
		return errors.New("duration_seconds and step_seconds must be positive, with step no greater than duration")
	}
	if !finite(w.AllocationRateMBs) || w.AllocationRateMBs < 0 {
		return errors.New("allocation_rate_mib_s must be non-negative")
	}
	if !finite(w.MutatorCPUCores) || w.MutatorCPUCores < 0 {
		return errors.New("mutator_cpu_cores must be non-negative")
	}
	if !finite(w.LiveFraction) || w.LiveFraction < 0 || w.LiveFraction > 1 {
		return errors.New("live_fraction must be in [0,1]")
	}
	return nil
}
func positive(v float64) bool { return finite(v) && v > 0 }
func finite(v float64) bool   { return !math.IsNaN(v) && !math.IsInf(v, 0) }

// Simulate deterministically advances the collector in fixed time slices. GC work is
// proportional to the live heap; allocation assists cover any deficit in mark throughput.
func Simulate(c Config, w Workload) (Result, error) {
	if err := c.Validate(); err != nil {
		return Result{}, fmt.Errorf("config: %w", err)
	}
	if err := w.Validate(); err != nil {
		return Result{}, fmt.Errorf("workload: %w", err)
	}
	goal := c.InitialHeapMiB * (1 + c.GOGC/100)
	if c.HeapGoal > 0 && c.HeapGoal < goal {
		goal = c.HeapGoal
	}
	if goal < c.InitialHeapMiB {
		goal = c.InitialHeapMiB
	}
	heap, live, markRemaining, debt := c.InitialHeapMiB, c.InitialHeapMiB*w.LiveFraction, 0.0, 0.0
	var out Result
	m := Metrics{DurationSeconds: w.DurationSeconds, PeakHeapMiB: heap}
	elapsed := 0.0
	for elapsed < w.DurationSeconds-1e-12 {
		dt := math.Min(w.StepSeconds, w.DurationSeconds-elapsed)
		allocation := w.AllocationRateMBs * dt
		heap += allocation
		live += allocation * w.LiveFraction
		m.AllocatedMiB += allocation
		if markRemaining <= 1e-12 && heap >= goal {
			markRemaining = math.Max(live, 0)
			m.GCCount++
		}
		gcBudget := c.CPUCount * c.GCPercentCPU * dt
		markCapacity := gcBudget * c.SweepMiBPerSec
		if markRemaining > 0 {
			markProgress := math.Min(markRemaining, markCapacity)
			markRemaining -= markProgress
			gcBudget -= markProgress / c.SweepMiBPerSec
			m.GCCPUSeconds += markProgress / c.SweepMiBPerSec
			// Assist the work that background marking cannot keep up with; it consumes
			// mutator time and directly reduces outstanding mark debt.
			newDebt := math.Max(0, allocation*math.Max(w.LiveFraction, 0.1)-markProgress)
			debt += newDebt
			assistCapacity := w.MutatorCPUCores * dt * c.AssistFraction * c.SweepMiBPerSec
			assisted := math.Min(debt, assistCapacity)
			debt -= assisted
			m.AssistSeconds += assisted / c.SweepMiBPerSec
			m.GCCPUSeconds += assisted / c.SweepMiBPerSec
			if markRemaining <= 1e-12 {
				// Sweep reclaims dead objects and establishes the next heap baseline.
				heap = math.Max(live, heap-(heap-live))
				goal = live * (1 + c.GOGC/100)
				if c.HeapGoal > 0 && goal > c.HeapGoal {
					goal = c.HeapGoal
				}
			}
		}
		if heap > c.HeapGoal {
			m.HeapLimitEvents++
		}
		if heap > m.PeakHeapMiB {
			m.PeakHeapMiB = heap
		}
		elapsed += dt
		out.Samples = append(out.Samples, Sample{TimeSeconds: elapsed, HeapMiB: heap, LiveMiB: live, GoalMiB: goal, MarkWorkRemainingMiB: markRemaining, AssistDebtMiB: debt, GCCPUSeconds: m.GCCPUSeconds, GCActive: markRemaining > 0})
	}
	m.FinalHeapMiB = heap
	m.AssistDebtMiB = debt
	m.GCsPerMinute = float64(m.GCCount) * 60 / w.DurationSeconds
	if w.MutatorCPUCores > 0 {
		m.GCShare = m.GCCPUSeconds / (w.DurationSeconds * (w.MutatorCPUCores + c.CPUCount*c.GCPercentCPU))
	}
	out.Metrics = m
	return out, nil
}
