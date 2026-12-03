package main

import (
	"bytes"
	"encoding/json"
	"strings"
	"testing"
)

func TestSweepRunsAreDeterministicAndApplyCartesianAxes(t *testing.T) {
	input := `{
		"config":{"initial_heap_mib":16,"heap_goal_mib":128,"gogc":100,"cpu_count":4,"gc_cpu_budget_fraction":0.2,"assist_fraction":0.5,"mark_mib_per_cpu_second":100,"sweep_mib_per_cpu_second":100},
		"workload":{"duration_seconds":2,"step_seconds":0.1,"allocation_rate_mib_s":4,"mutator_cpu_cores":2,"live_fraction":0.25},
		"sweep":{"allocation_rate_mib_s":[2,8],"gc_cpu_budget_fraction":[0.1,0.3]}
	}`
	var first, second bytes.Buffer
	if err := run(strings.NewReader(input), &first); err != nil {
		t.Fatal(err)
	}
	if err := run(strings.NewReader(input), &second); err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(first.Bytes(), second.Bytes()) {
		t.Fatal("identical sweep inputs produced different JSON")
	}
	var got SweepOutput
	if err := json.Unmarshal(first.Bytes(), &got); err != nil {
		t.Fatal(err)
	}
	if len(got.Runs) != 4 {
		t.Fatalf("got %d runs, want Cartesian product of 4", len(got.Runs))
	}
	want := [][2]float64{{2, .1}, {8, .1}, {2, .3}, {8, .3}}
	for i, run := range got.Runs {
		if run.Scenario.Workload.AllocationRateMBs != want[i][0] || run.Scenario.Config.GCPercentCPU != want[i][1] {
			t.Fatalf("run %d has allocation/cpu (%g,%g), want (%g,%g)", i, run.Scenario.Workload.AllocationRateMBs, run.Scenario.Config.GCPercentCPU, want[i][0], want[i][1])
		}
		if len(run.Result.Samples) == 0 {
			t.Fatalf("run %d has no time series", i)
		}
	}
}

func TestCLIRejectsEmptySweepAndTrailingJSON(t *testing.T) {
	base := `{"config":{"initial_heap_mib":16,"heap_goal_mib":128,"gogc":100,"cpu_count":4,"gc_cpu_budget_fraction":0.2,"assist_fraction":0.5,"mark_mib_per_cpu_second":100,"sweep_mib_per_cpu_second":100},"workload":{"duration_seconds":1,"step_seconds":0.1,"allocation_rate_mib_s":4,"mutator_cpu_cores":2,"live_fraction":0.25}`
	var singleJSON bytes.Buffer
	if err := run(strings.NewReader(base+`}`), &singleJSON); err != nil {
		t.Fatalf("single scenario rejected: %v", err)
	}
	var single Output
	if err := json.Unmarshal(singleJSON.Bytes(), &single); err != nil || len(single.Result.Samples) == 0 {
		t.Fatalf("single scenario output is malformed: err=%v", err)
	}
	for _, input := range []string{base + `,"sweep":{"allocation_rate_mib_s":[]}}`, base + `} {}`} {
		if err := run(strings.NewReader(input), &bytes.Buffer{}); err == nil {
			t.Fatalf("accepted invalid input %s", input)
		}
	}
}
