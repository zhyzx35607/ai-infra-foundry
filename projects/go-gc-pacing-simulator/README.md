# Go GC pacing simulator

A deterministic discrete-time model of a Go-style concurrent mark-and-sweep pacing loop. It tracks allocation, live heap, goal-triggered cycle start, background marking and sweeping, mutator allocation assists, reclamation, and heap-goal pressure. Mark and sweep throughput are configured separately in MiB per CPU-second.

## Run

From this directory:

```sh
go test ./...
go vet ./...
go run ./cmd/gc-pacing -input scenario.json
```

Pass `-input -` (the default) to read a scenario from stdin. The CLI emits the exact input and both per-step time series and aggregate metrics as JSON. Rates and sizes use MiB and seconds.

Example scenario:

```json
{
  "config": {
    "initial_heap_mib": 64,
    "heap_goal_mib": 256,
    "gogc": 100,
    "cpu_count": 4,
    "gc_cpu_budget_fraction": 0.25,
    "assist_fraction": 0.5,
    "mark_mib_per_cpu_second": 100,
    "sweep_mib_per_cpu_second": 100
  },
  "workload": {
    "duration_seconds": 30,
    "step_seconds": 0.1,
    "allocation_rate_mib_s": 12,
    "mutator_cpu_cores": 3,
    "live_fraction": 0.25
  }
}
```

`heap_goal_mib` caps the next heap target when reclaimable space permits; the target cannot be lower than the live set. Set it above the GOGC-derived target to disable cap pressure for the chosen scenario. `gc_cpu_budget_fraction` is the fraction of configured CPU capacity available to background marking and sweeping. `mark_mib_per_cpu_second` and `sweep_mib_per_cpu_second` set the work each CPU-second can perform in the corresponding phase; mutator assists use `assist_fraction` of the mutator CPU capacity while mark work remains. The model is a pacing exploration tool, not an exact implementation of any Go runtime release.

The time series includes an initial sample at zero and one sample per step. Allocation is applied before collector work; a cycle starts immediately if the initial heap has reached its target, otherwise at the end of the first idle step that reaches it. Trigger timing is therefore quantized to `step_seconds`, while mark and sweep work remain bounded by their CPU budgets.

`gc_count` and `gcs_per_minute` count cycle starts. `gc_cpu_share` divides GC CPU-seconds, including mutator assists, by configured mutator plus collector CPU capacity over the measured interval. The same values appear cumulatively in each time-series sample.

## Parameter sweeps

Add a `sweep` object to the scenario to run the Cartesian product of allocation-rate and background GC CPU-budget values. An omitted axis uses the corresponding value in the base scenario. Runs are emitted in stable order (CPU budget first, then allocation rate), and each run contains its effective scenario and full result. Sweeps are limited to 10,000 runs.

```json
{
  "config": {
    "initial_heap_mib": 64,
    "heap_goal_mib": 256,
    "gogc": 100,
    "cpu_count": 4,
    "gc_cpu_budget_fraction": 0.25,
    "assist_fraction": 0.5,
    "mark_mib_per_cpu_second": 100,
    "sweep_mib_per_cpu_second": 100
  },
  "workload": {
    "duration_seconds": 30,
    "step_seconds": 0.1,
    "allocation_rate_mib_s": 12,
    "mutator_cpu_cores": 3,
    "live_fraction": 0.25
  },
  "sweep": {
    "allocation_rate_mib_s": [6, 12, 24],
    "gc_cpu_budget_fraction": [0.1, 0.25, 0.4]
  }
}
```

The CLI emits `{"runs":[...]}` for sweeps and retains the `{"scenario":...,"result":...}` shape for a single run. Since the simulator has no random inputs, identical JSON produces byte-for-byte identical output.
