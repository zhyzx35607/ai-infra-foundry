# Lock-free queue lab

This standalone Rust crate compares a bounded MPMC sequence-number ring buffer with a mutex-backed `VecDeque`. Both queues return the rejected value on full and return an explicit empty result on dequeue.

The ring queue uses per-slot sequence numbers to publish initialized values with release/acquire ordering. `ArrayQueue<T>` is safe to share when `T: Send`. Capacity must be positive.

Run the seeded deterministic operation-budget workload with:

```sh
cargo run --release -- --capacity 1024 --producers 4 --consumers 4 \
  --operations 100000 --seed 185 --mode deterministic
```

Use `--duration-ms N` instead of `--operations N` for a time budget. `--mode stress` mixes the seed-driven worker stream into values while preserving duplicate detection. The executable prints one JSON array containing one report per implementation. Throughput counts enqueue and dequeue attempts, including full and empty results. Latency percentiles cover successful enqueue and dequeue calls. Worker records include attempt counts and operation outcomes. `lost_or_duplicated` compares the accepted and consumed value multisets after producers stop and consumers drain the queue.

Validate with `cargo test` and `cargo clippy --all-targets -- -D warnings`.
