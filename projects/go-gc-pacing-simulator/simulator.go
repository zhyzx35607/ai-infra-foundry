// Package gcpacing models the pacing loop of a concurrent mark-and-sweep collector.
package gcpacing

import (
	"errors"
	"fmt"
	"math"
)

const maxSimulationSteps = 1_000_000

// Workload describes constant allocation and mutator demand over a fixed interval.
// All heap and allocation quantities are MiB and all time quantities are seconds.
type Workload struct {
	DurationSeconds   float64 `json:"duration_seconds"`
	StepSeconds       float64 `json:"step_seconds"`
	AllocationRateMBs float64 `json:"allocation_rate_mib_s"`
	MutatorCPUCores   float64 `json:"mutator_cpu_cores"`
	LiveFraction      float64 `json:"live_fraction"`
}

// Config controls the heap goal, concurrent mark-and-sweep throughput, and CPU budget.
// Mark and sweep rates are measured in MiB per CPU-second, so the GC CPU budget directly
// limits the work a background collector can complete in each time step.
type Config struct {
	InitialHeapMiB       float64 `json:"initial_heap_mib"`
	HeapGoalMiB          float64 `json:"heap_goal_mib"`
	GOGC                 float64 `json:"gogc"`
	CPUCount             float64 `json:"cpu_count"`
	GCPercentCPU         float64 `json:"gc_cpu_budget_fraction"`
	AssistFraction       float64 `json:"assist_fraction"`
	MarkMiBPerCPUSecond  float64 `json:"mark_mib_per_cpu_second"`
	SweepMiBPerCPUSecond float64 `json:"sweep_mib_per_cpu_second"`
}

type phase string

const (
	phaseIdle  phase = "idle"
	phaseMark  phase = "mark"
	phaseSweep phase = "sweep"
)

// Sample is a state snapshot at the end of a time step. GCActive is true during either
// the mark or sweep phase. AssistDebtMiB is outstanding mark work after background work
// and mutator assists have used their available CPU for the step.
type Sample struct {
	TimeSeconds          float64 `json:"time_seconds"`
	Phase                string  `json:"phase"`
	HeapMiB              float64 `json:"heap_mib"`
	LiveMiB              float64 `json:"live_mib"`
	GoalMiB              float64 `json:"goal_mib"`
	HeapLimitMiB         float64 `json:"heap_limit_mib"`
	MarkWorkRemainingMiB float64 `json:"mark_work_remaining_mib"`
	SweepRemainingMiB    float64 `json:"sweep_remaining_mib"`
	AssistDebtMiB        float64 `json:"assist_debt_mib"`
	GCCPUSeconds         float64 `json:"gc_cpu_seconds"`
	GCCPUShare           float64 `json:"gc_cpu_share"`
	GCCount              int     `json:"gc_count"`
	GCsPerMinute         float64 `json:"gcs_per_minute"`
	GCActive             bool    `json:"gc_active"`
}

// Metrics summarizes a run. HeapLimitEvents counts an initially over-limit heap and
// subsequent crossings above the configured heap goal. HeapLimitSeconds sums steps that
// end above it. GCShare is GC CPU-seconds divided by configured mutator plus collector CPU
// capacity over the run.
type Metrics struct {
	DurationSeconds   float64 `json:"duration_seconds"`
	AllocatedMiB      float64 `json:"allocated_mib"`
	ReclaimedMiB      float64 `json:"reclaimed_mib"`
	FinalHeapMiB      float64 `json:"final_heap_mib"`
	PeakHeapMiB       float64 `json:"peak_heap_mib"`
	GCCount           int     `json:"gc_count"`
	GCsPerMinute      float64 `json:"gcs_per_minute"`
	GCCPUSeconds      float64 `json:"gc_cpu_seconds"`
	GCShare           float64 `json:"gc_cpu_share"`
	AssistDebtMiB     float64 `json:"assist_debt_mib"`
	PeakAssistDebtMiB float64 `json:"peak_assist_debt_mib"`
	AssistSeconds     float64 `json:"assist_seconds"`
	HeapLimitEvents   int     `json:"heap_limit_events"`
	HeapLimitSeconds  float64 `json:"heap_limit_seconds"`
}

type Result struct {
	Samples []Sample `json:"samples"`
	Metrics Metrics  `json:"metrics"`
}

func (c Config) Validate() error {
	if !positive(c.InitialHeapMiB) {
		return errors.New("initial_heap_mib must be positive")
	}
	if !positive(c.HeapGoalMiB) {
		return errors.New("heap_goal_mib must be positive")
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
	if !positive(c.MarkMiBPerCPUSecond) {
		return errors.New("mark_mib_per_cpu_second must be positive")
	}
	if !positive(c.SweepMiBPerCPUSecond) {
		return errors.New("sweep_mib_per_cpu_second must be positive")
	}
	if !finite(c.CPUCount * c.GCPercentCPU) {
		return errors.New("cpu_count and gc_cpu_budget_fraction are too large")
	}
	if !finite(c.InitialHeapMiB * (1 + c.GOGC/100)) {
		return errors.New("initial heap and gogc produce an unrepresentable target")
	}
	return nil
}

func (w Workload) Validate() error {
	if !positive(w.DurationSeconds) || !positive(w.StepSeconds) || w.StepSeconds > w.DurationSeconds {
		return errors.New("duration_seconds and step_seconds must be positive, with step no greater than duration")
	}
	steps := math.Ceil(w.DurationSeconds / w.StepSeconds)
	if !finite(steps) || steps > maxSimulationSteps {
		return fmt.Errorf("simulation requires more than %d steps", maxSimulationSteps)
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
	if !finite(w.AllocationRateMBs*w.DurationSeconds) || !finite(w.MutatorCPUCores*w.DurationSeconds) {
		return errors.New("workload totals are too large")
	}
	return nil
}

func positive(v float64) bool { return finite(v) && v > 0 }
func finite(v float64) bool   { return !math.IsNaN(v) && !math.IsInf(v, 0) }

// Simulate advances the collector in deterministic fixed time steps. Allocation happens
// before collector work within each step; a cycle starts at time zero if the initial heap
// already meets its target, or at the end of the first idle step that reaches the target.
// This bounds trigger overshoot by one step and makes the model reproducible without RNG.
func Simulate(c Config, w Workload) (Result, error) {
	if err := c.Validate(); err != nil {
		return Result{}, fmt.Errorf("config: %w", err)
	}
	if err := w.Validate(); err != nil {
		return Result{}, fmt.Errorf("workload: %w", err)
	}
	totalHeap := c.InitialHeapMiB + w.AllocationRateMBs*w.DurationSeconds
	goalFactor := 1 + c.GOGC/100
	backgroundCPU := c.CPUCount * c.GCPercentCPU * w.DurationSeconds
	assistCPU := w.MutatorCPUCores * c.AssistFraction * w.DurationSeconds
	if !finite(totalHeap) || !finite(totalHeap*goalFactor) || !finite(backgroundCPU) || !finite(assistCPU) ||
		!finite(backgroundCPU*c.MarkMiBPerCPUSecond) || !finite(assistCPU*c.MarkMiBPerCPUSecond) ||
		!finite(backgroundCPU*c.SweepMiBPerCPUSecond) || !finite((c.CPUCount+w.MutatorCPUCores)*w.DurationSeconds) {
		return Result{}, errors.New("config and workload totals are too large to simulate")
	}

	heap := c.InitialHeapMiB
	live := c.InitialHeapMiB * w.LiveFraction
	goal := nextGoal(c, live)
	markRemaining, sweepRemaining := 0.0, 0.0
	allocationSinceGC := 0.0
	currentPhase := phaseIdle
	var out Result
	m := Metrics{DurationSeconds: w.DurationSeconds, PeakHeapMiB: heap}
	wasOverLimit := heap > c.HeapGoalMiB
	if wasOverLimit {
		m.HeapLimitEvents++
	}

	completeCycle := func() {
		sweepRemaining = 0
		heap = live
		currentPhase = phaseIdle
		allocationSinceGC = 0
		goal = nextGoal(c, live)
	}
	beginCycle := func() {
		m.GCCount++
		allocationSinceGC = 0
		markRemaining = live
		if markRemaining > m.PeakAssistDebtMiB {
			m.PeakAssistDebtMiB = markRemaining
		}
		currentPhase = phaseMark
		if markRemaining <= 1e-12 {
			markRemaining = 0
			sweepRemaining = math.Max(0, heap-live)
			if sweepRemaining <= 1e-12 {
				completeCycle()
			} else {
				currentPhase = phaseSweep
			}
		}
	}
	if heap >= goal {
		beginCycle()
	}

	out.Samples = append(out.Samples, sample(0, currentPhase, heap, live, goal, markRemaining, sweepRemaining, m, c, w))
	stepCount := int(math.Ceil(w.DurationSeconds / w.StepSeconds))
	elapsed := 0.0
	for step := 0; step < stepCount; step++ {
		dt := math.Min(w.StepSeconds, w.DurationSeconds-elapsed)
		if dt <= 0 {
			break
		}
		allocation := w.AllocationRateMBs * dt
		liveAllocation := allocation * w.LiveFraction
		heap += allocation
		live += liveAllocation
		m.AllocatedMiB += allocation
		allocationSinceGC += allocation
		if heap > m.PeakHeapMiB {
			m.PeakHeapMiB = heap
		}
		preWorkOverLimit := heap > c.HeapGoalMiB
		if preWorkOverLimit && !wasOverLimit {
			m.HeapLimitEvents++
		}

		gcCPUCapacity := c.CPUCount * c.GCPercentCPU * dt
		if currentPhase == phaseMark {
			markRemaining += liveAllocation
			backgroundProgress := math.Min(markRemaining, gcCPUCapacity*c.MarkMiBPerCPUSecond)
			markRemaining -= backgroundProgress
			backgroundCPU := backgroundProgress / c.MarkMiBPerCPUSecond
			m.GCCPUSeconds += backgroundCPU

			// Outstanding mark work is the assist debt exposed to mutators. Assists use
			// only their configured slice of mutator CPU and reduce the same mark queue.
			if markRemaining > m.PeakAssistDebtMiB {
				m.PeakAssistDebtMiB = markRemaining
			}
			assistCapacity := w.MutatorCPUCores * c.AssistFraction * dt * c.MarkMiBPerCPUSecond
			assisted := math.Min(markRemaining, assistCapacity)
			markRemaining -= assisted
			assistCPU := assisted / c.MarkMiBPerCPUSecond
			m.AssistSeconds += assistCPU
			m.GCCPUSeconds += assistCPU
			if markRemaining < 1e-12 {
				markRemaining = 0
				sweepRemaining = math.Max(0, heap-live)
				if sweepRemaining <= 1e-12 {
					completeCycle()
				} else {
					currentPhase = phaseSweep
				}
			}
		} else if currentPhase == phaseSweep {
			newDead := allocation - liveAllocation
			sweepRemaining += newDead
			sweepProgress := math.Min(sweepRemaining, gcCPUCapacity*c.SweepMiBPerCPUSecond)
			sweepRemaining -= sweepProgress
			heap -= sweepProgress
			m.ReclaimedMiB += sweepProgress
			m.GCCPUSeconds += sweepProgress / c.SweepMiBPerCPUSecond
			if sweepRemaining < 1e-12 {
				completeCycle()
			}
		} else if heap >= goal && allocationSinceGC > 0 {
			beginCycle()
		}

		if heap > m.PeakHeapMiB {
			m.PeakHeapMiB = heap
		}
		overLimit := heap > c.HeapGoalMiB
		if overLimit {
			m.HeapLimitSeconds += dt
		}
		wasOverLimit = overLimit
		elapsed += dt
		if step == stepCount-1 {
			elapsed = w.DurationSeconds
		}
		out.Samples = append(out.Samples, sample(elapsed, currentPhase, heap, live, goal, markRemaining, sweepRemaining, m, c, w))
	}

	m.FinalHeapMiB = heap
	m.AssistDebtMiB = markRemaining
	m.GCsPerMinute = float64(m.GCCount) * 60 / w.DurationSeconds
	denominator := w.DurationSeconds * (c.CPUCount + w.MutatorCPUCores)
	if denominator > 0 {
		m.GCShare = math.Min(1, m.GCCPUSeconds/denominator)
	}
	out.Metrics = m
	return out, nil
}

func nextGoal(c Config, live float64) float64 {
	goal := live * (1 + c.GOGC/100)
	if goal > c.HeapGoalMiB {
		goal = c.HeapGoalMiB
	}
	if goal < live {
		goal = live
	}
	return goal
}

func sample(at float64, currentPhase phase, heap, live, goal, markRemaining, sweepRemaining float64, m Metrics, c Config, w Workload) Sample {
	share, frequency := 0.0, 0.0
	if at > 0 {
		capacity := at * (c.CPUCount + w.MutatorCPUCores)
		if capacity > 0 {
			share = math.Min(1, m.GCCPUSeconds/capacity)
		}
		frequency = float64(m.GCCount) * 60 / at
	}
	return Sample{
		TimeSeconds:          at,
		Phase:                string(currentPhase),
		HeapMiB:              heap,
		LiveMiB:              live,
		GoalMiB:              goal,
		HeapLimitMiB:         c.HeapGoalMiB,
		MarkWorkRemainingMiB: markRemaining,
		SweepRemainingMiB:    sweepRemaining,
		AssistDebtMiB:        markRemaining,
		GCCPUSeconds:         m.GCCPUSeconds,
		GCCPUShare:           share,
		GCCount:              m.GCCount,
		GCsPerMinute:         frequency,
		GCActive:             currentPhase != phaseIdle,
	}
}
