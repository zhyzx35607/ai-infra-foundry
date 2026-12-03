# Time-Series Retention Planner

This offline Rust planner estimates retained sample rows, encoded storage, and the cadence reduction implied by a tiered time-series retention policy. It accepts JSON on standard input and prints JSON on standard output.

## Policy model

A scenario defines a series count, a projection horizon, an optional late-data allowance, and one or more tiers. Tiers are ordered from finest to coarsest resolution. Their retention windows must increase in the same order. Each tier specifies an aggregation function and an explicit storage estimate with `bytes_per_sample` and optional `fixed_bytes_per_series`.

The supported aggregation names are `raw`, `mean`, `sum`, `min`, `max`, and `last`. The first tier represents the raw-resolution baseline. Subsequent tiers summarize data at their configured resolution.

Retention windows define age bands. The first tier covers ages from zero to its retention window. Each later tier covers ages from the previous tier's retention window to its own. Nominal age-band estimates are projected through `horizon_seconds`. If a transition occurs within that horizon, late-data grace rows can extend the source tier's storage end beyond the horizon. `as_of_unix_seconds` anchors age zero to an evaluation timestamp and defaults to zero. Set it to the actual evaluation time to phase age-space bucket grids against Unix-epoch boundaries. A bucket intersecting an age-band boundary is counted and the transition reports source- and target-grid alignment, with diagnostics for partial boundary buckets.

For each transition, the plan reports the boundary and late-data allowance. A bucket becomes final after its aligned end plus the allowance. The planner also attributes any late-data grace rows and storage to the source tier so the extra write window is visible in the estimate.

The resolution-loss estimate is a cadence-based proxy. It compares each tier's resolution with the raw resolution and weights the reduction by the raw observations assigned to that tier's age band. It describes temporal resolution reduction. It cannot estimate signal-specific distortion without input sample values and aggregation behavior.

Storage is an arithmetic estimate using the caller-provided bytes per stored sample and fixed bytes per series per tier. It does not infer compression, indexes, replication, or backend-specific metadata beyond those inputs.

## JSON input

The CLI accepts either one scenario object or a comparison object containing a `scenarios` array. Durations and resolutions are integer seconds.

```json
{
  "name": "balanced",
  "series": 1000,
  "horizon_seconds": 2592000,
  "as_of_unix_seconds": 1760000000,
  "late_data_seconds": 120,
  "tiers": [
    {
      "name": "raw",
      "resolution_seconds": 10,
      "retention_seconds": 3600,
      "aggregation": "raw",
      "bytes_per_sample": 16,
      "fixed_bytes_per_series": 8
    },
    {
      "name": "minute",
      "resolution_seconds": 60,
      "retention_seconds": 86400,
      "aggregation": "mean",
      "bytes_per_sample": 8,
      "fixed_bytes_per_series": 4
    },
    {
      "name": "hourly",
      "resolution_seconds": 3600,
      "retention_seconds": 2592000,
      "aggregation": "mean",
      "bytes_per_sample": 8,
      "fixed_bytes_per_series": 4
    }
  ]
}
```

Run the planner with:

```sh
cargo run --offline --manifest-path projects/timeseries-retention-planner/Cargo.toml < scenario.json
```

A comparison request preserves the supplied scenario order and returns one plan per scenario:

```json
{
  "scenarios": [
    {
      "name": "compact",
      "series": 1000,
      "horizon_seconds": 86400,
      "tiers": [
        { "name": "raw", "resolution_seconds": 10, "retention_seconds": 3600, "aggregation": "raw", "bytes_per_sample": 16 },
        { "name": "minute", "resolution_seconds": 60, "retention_seconds": 86400, "aggregation": "mean", "bytes_per_sample": 8 }
      ]
    },
    {
      "name": "long-raw",
      "series": 1000,
      "horizon_seconds": 86400,
      "tiers": [
        { "name": "raw", "resolution_seconds": 10, "retention_seconds": 7200, "aggregation": "raw", "bytes_per_sample": 16 },
        { "name": "minute", "resolution_seconds": 60, "retention_seconds": 86400, "aggregation": "mean", "bytes_per_sample": 8 }
      ]
    }
  ]
}
```

The planner bounds input to 1 MiB, a scenario to 32 tiers, a comparison to 64 scenarios, series count to one billion, and resolutions, retention windows, and projection horizons to 100 years. Invalid policies exit with status 2 and a JSON diagnostic on standard error. Successful output includes per-tier and total sample and byte estimates, transition schedules, the resolution-loss proxy, and diagnostics for alignment, expired age ranges, or late-data behavior.
