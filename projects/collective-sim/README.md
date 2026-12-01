# collective-sim

A deterministic, hardware-independent estimator for ring and binary-tree all-reduce communication. It accepts a directed link topology with per-link bandwidth (bytes/s) and latency (seconds), builds a byte-accounted schedule, and models link serialization and collective step dependencies.

Run `cargo run --manifest-path projects/collective-sim/Cargo.toml -- --input projects/collective-sim/scenarios/fixed-topology.json`. With no `--input`, the CLI reads a scenario from stdin. Output uses schema version 1 and contains each algorithm's completion estimate, total bytes sent, per-link utilization, schedule, critical-path transfer, and a ring/tree comparison.

Scenario JSON fields are `devices`, `links`, `tensor_bytes`, and optional `algorithms` (`ring`, `tree`). Links are directed. The tree algorithm uses device list order as rank order and binary reduction/broadcast over reachable directed links. Ring accounts uneven tensor partitions exactly; for `N` devices, aggregate endpoint bytes are `2 * (N - 1) * tensor_bytes`.
