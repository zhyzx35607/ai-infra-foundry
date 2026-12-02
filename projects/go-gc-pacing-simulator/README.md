# Go GC pacing simulator

A deterministic discrete-time model of a Go-style concurrent mark-and-sweep pacing loop. It tracks allocation, live heap, goal-triggered cycle start, background mark capacity, mutator allocation assists, sweep/reclamation, and hard heap-goal pressure.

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
    "heap_goal": 256,
    "gogc": 100,
    "cpu_count": 4,
    "gc_cpu_budget_fraction": 0.25,
    "assist_fraction": 0.5,
    "sweep_mib_s": 100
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

`heap_goal` is an absolute cap on the next heap target. Set it above the GOGC-derived target to disable cap pressure for the chosen scenario. `gc_cpu_budget_fraction` is the fraction of configured CPU capacity available to background marking; mutator assists use `assist_fraction` of the mutator CPU capacity while mark work remains. The model is a pacing exploration tool, not an exact implementation of any Go runtime release.
