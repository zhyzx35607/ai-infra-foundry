# GPU checkpoint planner

The planner accepts a JSON request on stdin or from a file path and emits a deterministic JSON layout and cost report. A feasible plan exits with status 0. A costed plan that violates a storage, recovery-time, or checkpoint-interval limit is still emitted and exits with status 2. Invalid inputs are rejected with an error.

```sh
cargo run --manifest-path projects/gpu-checkpoint-planner/Cargo.toml -- projects/gpu-checkpoint-planner/fixtures/multi-rank.json
```

Each shard's `bytes` is its contribution on every listed rank. The planner conserves those rank-local bytes, then estimates encoded write volume using replication or erasure coding. Staging is bounded per rank and reported in batches. Storage throughput is treated as aggregate throughput.
