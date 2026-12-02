# MoE Routing Capacity Planner

An offline Rust simulator for comparing mixture-of-experts token routing policies. It generates reproducible synthetic routing workloads and estimates expert capacity, overflow, load balance, and padding without requiring a model or GPU.

## Routing model

Each token has a deterministic ranked list of experts. Top-k routing submits its first `k` choices, with a per-expert capacity derived from the number of tokens, `k`, expert count, and capacity factor. Accepted assignments consume capacity; overflow assignments can be dropped or sent to the next available choice. Expert-choice routing instead fills each expert's capacity from its highest-scoring candidate tokens, so a token may receive fewer or more than `k` assignments. These are planning models: they do not model learned router scores, communication cost, or kernel execution time.

The synthetic workload generator is seeded and supports configurable expert preference skew and burstiness. Identical seeds and parameters produce identical workloads and reports.

## Metrics

Reports include per-expert assignment loads and capacity, coefficient of variation for load imbalance, accepted, dropped, and rerouted assignments, tokens receiving no assignment, capacity utilization, and padding waste (unused slots in allocated expert capacity). Assignment counts and capacity accounting are reported explicitly so a sweep can be checked against hand-computable cases.

## CLI

Run a seeded policy and capacity-factor sweep and emit JSON:

```sh
cargo run --manifest-path projects/moe-routing-capacity-planner/Cargo.toml --offline -- \
  --tokens 4096 --experts 8 --top-k 2 --seed 17 \
  --skew 0.8 --burstiness 0.2 --policies token-choice,expert-choice \
  --capacity-factors 1.0,1.25,1.5 --overflow reroute
```

The CLI emits a JSON array with one result row per policy and capacity-factor pair. Results are deterministic and suitable for saving as a machine-readable comparison artifact. Skew and burstiness must each be in `[0, 1]`.

## Build and verify

```sh
cargo test --manifest-path projects/moe-routing-capacity-planner/Cargo.toml --offline
cargo clippy --manifest-path projects/moe-routing-capacity-planner/Cargo.toml --offline --all-targets -- -D warnings
```
