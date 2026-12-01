# GPU kernel occupancy lab

This Rust library estimates resident blocks, resident warps, and theoretical occupancy from device limits, per-thread register use, shared-memory use, and launch dimensions. It also checks whether a launch is feasible and reports which resource limits occupancy. The model is analytical and does not require access to a GPU.

The JSONL executable reads one workload per line. Each workload supplies a `device` profile, a `kernel` resource description, and an ordered `candidates` array of launch configurations. Device profiles are explicit inputs, so the same kernel can be compared across devices. Each output line contains the analyses in candidate order.

An optional `seed` value is retained in each output record for workload provenance. Analysis is deterministic and does not sample or randomize candidates. The seeded register-, shared-memory-, and block-limited examples can be replayed with:

```sh
cargo run --quiet --manifest-path projects/gpu-kernel-occupancy-lab/Cargo.toml < projects/gpu-kernel-occupancy-lab/examples/seeded-workloads.jsonl
```

```sh
cargo run --manifest-path projects/gpu-kernel-occupancy-lab/Cargo.toml < projects/gpu-kernel-occupancy-lab/examples/candidates.jsonl
```

Example input:

```json
{"device":{"name":"example","sm_count":80,"warp_size":32,"max_warps_per_sm":64,"max_blocks_per_sm":16,"max_threads_per_block":1024,"max_registers_per_sm":65536,"registers_per_block":65536,"max_shared_memory_per_sm":98304,"shared_memory_per_block":49152,"max_grid_blocks":2147483647},"kernel":{"name":"vector_add","registers_per_thread":32,"static_shared_memory_bytes":0,"dynamic_shared_memory_bytes":0},"candidates":[{"threads_per_block":128,"grid_blocks":640},{"threads_per_block":256,"grid_blocks":320}]}
```
