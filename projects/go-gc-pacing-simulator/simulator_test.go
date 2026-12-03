package gcpacing

import "testing"

func TestDeterminismAndAllocationPressure(t *testing.T) {
	c := Config{
		InitialHeapMiB:       64,
		HeapGoalMiB:          160,
		GOGC:                 100,
		CPUCount:             4,
		GCPercentCPU:         .1,
		AssistFraction:       0,
		MarkMiBPerCPUSecond:  10,
		SweepMiBPerCPUSecond: 20,
	}
	w := Workload{DurationSeconds: 20, StepSeconds: .1, AllocationRateMBs: 8, MutatorCPUCores: 3, LiveFraction: .5}
	a, err := Simulate(c, w)
	if err != nil {
		t.Fatal(err)
	}
	b, err := Simulate(c, w)
	if err != nil {
		t.Fatal(err)
	}
	if a.Metrics != b.Metrics || len(a.Samples) != len(b.Samples) {
		t.Fatal("same fixed scenario produced different metrics or sample counts")
	}
	for i := range a.Samples {
		if a.Samples[i] != b.Samples[i] {
			t.Fatalf("sample %d differs for identical runs", i)
		}
	}

	w.AllocationRateMBs *= 2
	higher, err := Simulate(c, w)
	if err != nil {
		t.Fatal(err)
	}
	if higher.Metrics.AllocatedMiB <= a.Metrics.AllocatedMiB {
		t.Fatalf("increased allocation did not increase allocated bytes: low=%g high=%g", a.Metrics.AllocatedMiB, higher.Metrics.AllocatedMiB)
	}
	if higher.Metrics.PeakAssistDebtMiB <= a.Metrics.PeakAssistDebtMiB {
		t.Fatalf("saturated marking workload should increase peak assist debt: low=%g high=%g", a.Metrics.PeakAssistDebtMiB, higher.Metrics.PeakAssistDebtMiB)
	}
	if higher.Metrics.GCCount < a.Metrics.GCCount {
		t.Fatalf("higher allocation unexpectedly reduced cycles: low=%d high=%d", a.Metrics.GCCount, higher.Metrics.GCCount)
	}
}

func TestMarkSweepAndHeapAccounting(t *testing.T) {
	c := Config{
		InitialHeapMiB:       64,
		HeapGoalMiB:          128,
		GOGC:                 100,
		CPUCount:             2,
		GCPercentCPU:         .5,
		AssistFraction:       .5,
		MarkMiBPerCPUSecond:  8,
		SweepMiBPerCPUSecond: 4,
	}
	w := Workload{DurationSeconds: 8, StepSeconds: .25, AllocationRateMBs: 4, MutatorCPUCores: 1, LiveFraction: .25}
	r, err := Simulate(c, w)
	if err != nil {
		t.Fatal(err)
	}
	if r.Metrics.GCCount == 0 || r.Metrics.ReclaimedMiB == 0 {
		t.Fatalf("expected at least one collection and nonzero sweep: %+v", r.Metrics)
	}
	if r.Metrics.GCCPUSeconds <= 0 || r.Metrics.AssistSeconds <= 0 {
		t.Fatalf("expected bounded background and assist work: %+v", r.Metrics)
	}
	if r.Metrics.PeakHeapMiB < r.Metrics.FinalHeapMiB || r.Metrics.FinalHeapMiB < 0 {
		t.Fatalf("invalid heap aggregates: %+v", r.Metrics)
	}
	last := r.Samples[len(r.Samples)-1]
	if last.TimeSeconds != w.DurationSeconds || last.GCCPUShare != r.Metrics.GCShare || last.GCCount != r.Metrics.GCCount || last.GCsPerMinute != r.Metrics.GCsPerMinute {
		t.Fatalf("final time-series sample disagrees with aggregate metrics: sample=%+v metrics=%+v", last, r.Metrics)
	}
	if diff := (c.InitialHeapMiB + r.Metrics.AllocatedMiB) - r.Metrics.ReclaimedMiB - r.Metrics.FinalHeapMiB; diff < -1e-8 || diff > 1e-8 {
		t.Fatalf("heap accounting does not balance (difference %g): %+v", diff, r.Metrics)
	}
	for i, s := range r.Samples {
		if s.HeapMiB+1e-9 < s.LiveMiB || s.GCCPUSeconds > float64(i)*w.StepSeconds*(c.CPUCount*c.GCPercentCPU+w.MutatorCPUCores)+1e-9 {
			t.Fatalf("sample %d violates heap or CPU bounds: %+v", i, s)
		}
	}
}

func TestValidation(t *testing.T) {
	c := validConfig()
	w := validWorkload()
	tests := []struct {
		name string
		c    Config
		w    Workload
	}{
		{"negative allocation", c, func() Workload { x := w; x.AllocationRateMBs = -1; return x }()},
		{"zero goal", func() Config { x := c; x.HeapGoalMiB = 0; return x }(), w},
		{"invalid CPU fraction", func() Config { x := c; x.GCPercentCPU = 1.01; return x }(), w},
		{"zero mark rate", func() Config { x := c; x.MarkMiBPerCPUSecond = 0; return x }(), w},
		{"excessive steps", c, func() Workload { x := w; x.DurationSeconds = 1001; x.StepSeconds = .001; return x }()},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			if _, err := Simulate(tt.c, tt.w); err == nil {
				t.Fatal("invalid input accepted")
			}
		})
	}
}

func validConfig() Config {
	return Config{InitialHeapMiB: 10, HeapGoalMiB: 20, GOGC: 100, CPUCount: 2, GCPercentCPU: .2, AssistFraction: .5, MarkMiBPerCPUSecond: 10, SweepMiBPerCPUSecond: 10}
}

func validWorkload() Workload {
	return Workload{DurationSeconds: 1, StepSeconds: .1, AllocationRateMBs: 1, MutatorCPUCores: 1, LiveFraction: .5}
}
