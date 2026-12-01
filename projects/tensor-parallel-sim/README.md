# Tensor-parallel communication simulator

This standalone Rust crate estimates collective communication time and rank/link traffic from explicit directed topology links. Bandwidth is bytes per second and latency is seconds per message startup. Tensor sizes are bytes. Each link is treated as an independent full-duplex path. The simulator excludes contention, protocol overhead, computation, and overlap.

Run a single workload from JSON on stdin or from a file:

```sh
cargo run --manifest-path projects/tensor-parallel-sim/Cargo.toml -- --input workload.json
```

Run a deterministic JSONL sweep across topology profiles, tensor sizes, collectives, and algorithms:

```sh
cargo run --manifest-path projects/tensor-parallel-sim/Cargo.toml -- --input projects/tensor-parallel-sim/examples/sweep.json --sweep
```

Sweep order is stable: topology names are sorted, followed by listed tensor sizes, collectives, and algorithms. Each JSONL row includes per-rank sent and received bytes, the estimated critical path, and its slowest directed link.
