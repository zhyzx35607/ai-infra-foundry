# Linux Socket Buffer and Queueing Capacity Planner

A deterministic, unprivileged estimator for TCP buffer sizing and Linux socket memory bounds. Input is JSON (`fixtures/workloads.json`); output is stable pretty-printed JSON with scenarios sorted by name. Exit status is 2 when a scenario violates a modeled constraint.

BDP uses `ceil(rate_bits_per_second * RTT_millis / 8000)` bytes. Burst duration uses `ceil(burst_bits * 1000 / target_bits_per_second)` milliseconds. Memory uses configured send plus receive bytes per socket, bounded independently by the per-socket `tcp_[rw]mem`/`[rw]mem_max` caps and global `tcp_mem_pages * page_size_bytes`. Kernel object overhead, autotuning dynamics, workload concurrency variation, and network/app pacing are excluded; values are planning estimates, not host measurements.

Run offline with:

```sh
cargo run --manifest-path projects/socket-buffer-capacity-planner/Cargo.toml --offline -- projects/socket-buffer-capacity-planner/fixtures/workloads.json
cargo test --manifest-path projects/socket-buffer-capacity-planner/Cargo.toml --offline
```
