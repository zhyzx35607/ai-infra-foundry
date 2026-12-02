# LSM Compaction Planner

This crate plans work from segment ranges, byte sizes, tombstone bytes, and age metadata. It is a deterministic simulator and does not execute compactions.

`cargo test --manifest-path projects/lsm-compaction-planner/Cargo.toml`

Compare policies on a reproducible workload with `cargo run --manifest-path projects/lsm-compaction-planner/Cargo.toml -- benchmark 42 100`. Output is JSON with both schedules and aggregate read-amplification delta, write-amplification, and reclaimed bytes.

Policies are `size_tiered`, `leveled`, and `tombstone_first`. Level zero permits overlapping ranges. Higher numbered levels require non-overlapping segments. Candidate size includes the source and all overlapping target segments. The aggregate byte budget covers the complete schedule. The starvation bonus is capped at `starvation_limit` age units, and concurrency limits selected decisions.

For explicit inputs, invoke `plan metadata.json config.json leveled`. Metadata has `levels`, each with `number` and `segments`. A segment has `id`, inclusive `min_key` and `max_key`, `bytes`, `tombstone_bytes`, and optional `age`. Config has `byte_budget`, `max_concurrent`, `starvation_limit`, and optional `tombstone_reclaim_percent`.
