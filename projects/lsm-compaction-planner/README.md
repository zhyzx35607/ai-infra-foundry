# LSM Compaction Planner

This crate creates a deterministic sequential compaction schedule from segment ranges, byte sizes, tombstone bytes, age metadata, and resource limits. It simulates resulting levels but does not execute filesystem compactions.

It also evaluates a validated long-run workload model across leveled and tiered policies. `evaluate` reports read, write, and space amplification, per-level contributions, weighted storage cost, the dominant constraint, and any violated limits. The analytical evaluator is deterministic and does not require a database; its rates are estimates rather than engine-specific measurements.

## Workload schedule simulation

Run `cargo run --offline --manifest-path projects/lsm-compaction-planner/Cargo.toml -- compare-lsm projects/lsm-compaction-planner/examples/lsm-scenario.json` to compare both policies. It emits deterministic JSON with per-level bytes, runs, amplification, compaction I/O, costs, the dominant bottleneck, and violated constraints. Replace `compare-lsm` with `sweep-lsm` and add `2,4,8` to evaluate both policies for each size ratio in that order. JSON inputs are limited to 1 MiB, a sweep accepts at most 64 ratios, and a single plan is limited to 100,000 flush and compaction events.

The simulation flushes the configured ingest into base-level-sized runs, cascades compactions through geometric level capacities, and reclaims tombstones when compaction reaches the final level. Leveled compactions rewrite the configured fraction of the destination level; tiered compactions retain up to `size_ratio` runs before merging them. `overlap` is that leveled destination rewrite fraction, from 0 through 1. These assumptions make policy trade-offs reproducible without a live database; they are a planning model rather than a prediction of a specific engine's file layout.

`cargo test --manifest-path projects/lsm-compaction-planner/Cargo.toml`

Compare all three policies on a reproducible workload with `cargo run --manifest-path projects/lsm-compaction-planner/Cargo.toml -- compare 42 100` (or `benchmark`). Workloads are bounded to 10,000 segments per level and comparison plans use a concurrency limit of eight. Output is stable JSON with schedules, byte totals, write amplification (written bytes divided by source bytes), peak temporary bytes, resulting levels, space amplification, and reclaimed tombstone bytes.

Policies are `size_tiered`, `leveled`, and `tombstone_first`. Level zero permits overlapping ranges. Higher numbered levels require non-overlapping segments. The planner refreshes target overlaps and capacity against the evolving layout before every decision. The aggregate byte budget covers the complete schedule. The starvation bonus is capped at `starvation_limit` age units, and concurrency limits selected decisions.

For explicit inputs, invoke `plan metadata.json config.json leveled`. Metadata has `levels`, each with `number` and `segments`. A segment has `id`, inclusive `min_key` and `max_key`, `bytes`, `tombstone_bytes`, and optional `age`. Config has `byte_budget`, `max_concurrent`, `starvation_limit`, optional `tombstone_reclaim_percent`, optional `fanout` (size-tiered batch width), and optional `level_capacities` (byte limits keyed by level number). Size-tiered groups up to `fanout` ordered source files; leveled and tombstone-first schedule one source at a time. Capacity checks model target bytes after replacement, and temporary space reports the largest new output footprint.

Evaluate the included scenario with `cargo run --offline --manifest-path projects/lsm-compaction-planner/Cargo.toml -- evaluate projects/lsm-compaction-planner/examples/sample-scenario.json tiered`. Run a deterministic size-ratio sweep with `... -- sweep <scenario.json> 4,8,10,12`; every ratio compares leveled then tiered. Input JSON is capped at 1 MiB and sweeps at 128 ratios.
