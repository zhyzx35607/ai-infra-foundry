# Context Parallelism Planner

An offline Rust library and CLI for comparing analytical ring-attention and all-gather estimates for transformer context-parallel execution.

```sh
cargo run --offline --manifest-path projects/context-parallelism-planner/Cargo.toml -- estimate projects/context-parallelism-planner/fixtures/base.json
cargo run --offline --manifest-path projects/context-parallelism-planner/Cargo.toml -- sweep projects/context-parallelism-planner/fixtures/base.json 42 64
```

Input specifies model dimensions and data type width, workload sequence/batch/context ranks and mode, per-rank memory and compute capacity, link bandwidth/latency, and topology. Unknown JSON fields, invalid dimensions, nonfinite latency, and arithmetic overflow are reported as errors. Each estimate includes modeled bytes per rank, hops, bandwidth-plus-latency communication time, activation storage, dense-attention FLOPs, total modeled time, and memory/divisibility diagnostics. Strategies are sorted by estimated time with name as a stable tie-break.

Assumptions are returned in each estimate report. The model counts dense attention projections and score/value matrix products at 2 FLOPs per MAC. It excludes MLPs, optimizer state, kernel overhead, temporary workspace, gradients, and protocol headers. Activation storage keeps one hidden-state tensor per layer. Ring traffic exchanges K/V blocks in `ranks - 1` rounds; all-gather replicates each rank's local hidden-state shard. Communication and compute times are summed without overlap. The sweep uses a fixed xorshift64 seed and sequence multipliers in 1..=4, yielding deterministic latency and memory sensitivity samples.
