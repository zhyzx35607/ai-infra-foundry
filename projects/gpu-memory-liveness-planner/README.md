# GPU Workload Memory Liveness Planner

Standalone Rust CLI that validates a bounded dependency-ordered workload, derives tensor lifetimes, and reports a safe non-reusing reservation alongside deterministic lifetime-aware reuse. JSON output contains peak live bytes, fit status, critical live tensors, reserved high-water bytes, fragmentation, reuse count, and placements.

```sh
cargo run --manifest-path projects/gpu-memory-liveness-planner/Cargo.toml -- projects/gpu-memory-liveness-planner/fixtures/reuse.json
cargo test --manifest-path projects/gpu-memory-liveness-planner/Cargo.toml
cargo clippy --manifest-path projects/gpu-memory-liveness-planner/Cargo.toml --all-targets -- -D warnings
```

The input file is capped at 64 MiB, with at most 100,000 operations and 1,000,000 tensors. Operation IDs and tensor IDs must be unique and nonempty; dependencies must form a DAG; sizes and alignments must be positive and alignment a power of two. A tensor is live from its producer through its last consumer. At a shared boundary, releases happen before allocations. Persistent tensors live through the graph horizon. All byte arithmetic is checked.
