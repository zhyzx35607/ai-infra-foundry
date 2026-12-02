# Model Shard Placement Planner

Deterministic Rust planner for assigning shards and replicas to devices. Input is a JSON object containing `devices` (`id`, `memory_bytes`, optional `reserved_bytes`), undirected `links` (`a`, `b`, `bandwidth_bytes_per_second`, optional `latency_micros`), `shards` (`id`, `size_bytes`, optional `replicas`, `communicate_bytes_per_second`, and `allowed_devices`), and optional placement `constraints`.

Run `cargo run --release -- fixtures/feasible.json` (or pass `-` to read stdin). The CLI compares `balanced`, `bandwidth`, and `affinity` strategies and emits deterministic JSON with placements, per-device memory usage, communication cost, feasibility, and actionable diagnostics. Run checks with `cargo build --locked`, `cargo test --locked`, and `cargo clippy --all-targets --locked -- -D warnings`.

Capacity is computed with checked limits after reserved and minimum-free memory. Replicas occupy distinct devices; `connected_replicas` can require all copies to share a connected component. Link cost uses shortest paths with inverse bandwidth and latency. Estimated communication cost combines the per-shard communication rate across each replica set and between each pair of shard primaries. The search uses deterministic strategy-specific device ranking and bounded backtracking.
