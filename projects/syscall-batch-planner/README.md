# Syscall Batch Planner

A deterministic, unprivileged workload model for comparing per-operation syscalls with fixed-count and deadline-bounded batching. It accounts for syscall fixed overhead, per-byte work, a configurable per-batch queueing delay, and the wait needed to collect a batch. The planner is an analytical estimate, not a Linux tracing tool.

## Input and use

`workload.example.json` is the schema example. Operations must appear in nondecreasing arrival-time order, have positive sizes no larger than `max_batch_bytes`, and use milliseconds for arrival times. Costs and batching deadlines are in microseconds. Policies can be `immediate`, `fixed_count` with a positive count, or `deadline` with a positive maximum count and nonnegative deadline.

```sh
cargo run --offline --release -- --input workload.example.json
```

The JSON output ranks policies by modeled completion time, then p99 operation latency. It reports syscall count, throughput, the sorted batch-size distribution, mean batch size, mean and p95 queue delay, and p99 latency.

## Model assumptions

There is one FIFO worker and no concurrent batches. A syscall batch pays the fixed syscall overhead once plus per-byte cost for its total payload, as well as the configured fixed per-batch queueing delay. A deadline is measured from the first operation in the batch; a later operation beyond the deadline starts the next batch. The byte cap always forces a flush before adding an operation that would exceed it. The model excludes scheduler variability, kernel behavior, contention, copy costs beyond the supplied per-byte coefficient, and hardware effects. All inputs and calculations are deterministic; no seed is required because this is a replay of explicit arrivals and sizes.

## Verification

```sh
cargo test --offline
cargo fmt --check
cargo clippy --offline --all-targets -- -D warnings
```
