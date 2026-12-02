# SIMD-aware hash join planner

An offline Rust planner that compares in-memory hash, partitioned hash, and sort-merge joins using relation statistics and hardware parameters. It reports estimated cycles, hash working-set bytes, spill traffic, SIMD vectorized and scalar row counts, risks, and rationale. Estimates are comparative planning costs rather than calibrated elapsed time.

## Input

Run `cargo run -- plan input.json`. Schema version 1 takes `left` and `right` relation objects with `rows`, `row_width_bytes`, `key_width_bytes`, `distinct_keys`, and `max_key_fraction`, plus `hardware` with `memory_budget_bytes`, `hash_entry_overhead_bytes`, `simd_lanes`, `cycles_per_row`, `memory_bandwidth_bytes_per_cycle`, `spill_bandwidth_bytes_per_cycle`, and `compare_cycles_per_row`.

The planner validates positive sizes, width constraints, cardinality bounds, skew consistency, and finite positive hardware costs. JSON output includes every candidate in deterministic cost order and the selected candidate.

## Seeded workload sweep

`cargo run -- sweep 612` emits a deterministic JSON sweep across skew, key cardinality, and memory scenarios. The seed is included in each result so output can be traced to the requested run.

## Checks

`cargo test --offline` runs the behavioral tests. `cargo clippy --offline --all-targets -- -D warnings` enforces strict linting.
