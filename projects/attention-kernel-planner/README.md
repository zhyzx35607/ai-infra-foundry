# Attention Kernel Shape and Tiling Feasibility Planner

A standalone Rust estimator for attention tile configurations. It validates a typed batch/sequence/head workload, enumerates query tiles of 16/32/64 rows, key tiles of 32/64/128 rows, and 4/8 warps, then checks shared-memory, register-proxy, thread, and residency limits. Each candidate reports useful and padded pair work, modeled memory traffic, occupancy estimates, global scratch, a stable latency score, and explicit rejection reasons. No GPU runtime is used.

Run a JSONL sweep from a file or standard input:

```sh
cargo run --manifest-path projects/attention-kernel-planner/Cargo.toml -- sweep projects/attention-kernel-planner/fixtures/sweep.jsonl
cargo run --manifest-path projects/attention-kernel-planner/Cargo.toml -- sweep - < workloads.jsonl
```

Every nonempty input line is a strict object with `schema_version: 1`, a `workload`, and hardware limits. Each output line is a JSON report with `candidate_table` and the selected tile, or `null` when no candidate is feasible. Invalid JSON or invalid workload/hardware values stop the sweep with a line-numbered error on stderr.

Example workload:

```json
{"schema_version":1,"workload":{"id":"decode_prefill","batch":4,"sequence":2048,"heads":32,"head_dim":64,"dtype":"f16","causal":true},"hardware":{"sm_count":80,"warp_width":32,"max_threads_per_block":1024,"max_threads_per_sm":2048,"max_blocks_per_sm":16,"max_shared_memory_per_block_bytes":98304,"shared_memory_per_sm_bytes":167936,"registers_per_sm":65536,"max_registers_per_thread":255,"memory_bandwidth_bytes_per_s":1000000000000,"compute_flops_per_s":100000000000000,"launch_latency_ns":5000}}
```

The model assumes fused online softmax with no global scratch, one shared-memory Q tile and one K/V tile per block, and no cache reuse across CTAs. Causal workloads count triangular useful pairs and issue tile-shaped work for masked regions. The register count is a proxy, and latency scales peak bandwidth and compute by estimated warp and grid occupancy; scores are for comparing candidates under the same stated assumptions, not calibrated device predictions.
