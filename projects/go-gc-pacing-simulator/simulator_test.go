package gcpacing

import "testing"

func TestDeterminismAndAllocationMonotonicity(t *testing.T) {
	c := Config{InitialHeapMiB: 64, HeapGoal: 160, GOGC: 100, CPUCount: 4, GCPercentCPU: .25, AssistFraction: .5, SweepMiBPerSec: 100}
	w := Workload{DurationSeconds: 20, StepSeconds: .1, AllocationRateMBs: 8, MutatorCPUCores: 3, LiveFraction: .25}
	a, err := Simulate(c, w)
	if err != nil {
		t.Fatal(err)
	}
	b, err := Simulate(c, w)
	if err != nil {
		t.Fatal(err)
	}
	if len(a.Samples) != len(b.Samples) || a.Metrics != b.Metrics {
		t.Fatal("same scenario produced different results")
	}
	for i := range a.Samples {
		if a.Samples[i] != b.Samples[i] {
			t.Fatalf("sample %d differs", i)
		}
	}
	w.AllocationRateMBs *= 2
	higher, err := Simulate(c, w)
	if err != nil {
		t.Fatal(err)
	}
	if higher.Metrics.AllocatedMiB <= a.Metrics.AllocatedMiB || higher.Metrics.GCCount < a.Metrics.GCCount || higher.Metrics.PeakHeapMiB < a.Metrics.PeakHeapMiB {
		t.Fatalf("allocation increase was not monotone: low=%+v high=%+v", a.Metrics, higher.Metrics)
	}
}

func TestValidation(t *testing.T) {
	c := Config{InitialHeapMiB: 10, HeapGoal: 20, GOGC: 100, CPUCount: 2, GCPercentCPU: .2, AssistFraction: .5, SweepMiBPerSec: 10}
	w := Workload{DurationSeconds: 1, StepSeconds: .1, AllocationRateMBs: 1, MutatorCPUCores: 1, LiveFraction: .5}
	w.AllocationRateMBs = -1
	if _, err := Simulate(c, w); err == nil {
		t.Fatal("negative allocation accepted")
	}
}
