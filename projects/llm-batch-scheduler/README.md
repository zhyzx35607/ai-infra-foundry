# Deadline- and Token-Aware LLM Batch Scheduler

A deterministic offline scheduler for inference requests. The library validates request and service-profile bounds, groups requests only when model and adapter match, and enforces aggregate prompt-plus-generation token and sequence limits. Service time is estimated from batch-maximum prompt and decode lengths, per-profile token rates, and launch overhead. Requests that cannot meet their deadline even alone receive an explicit rejection reason; batching is reduced when a combination would miss an admitted request's deadline.

Policies are `earliest_deadline`, `priority` (larger numeric priority wins), and `best_fit` (largest token demand first). All ties resolve by stable request fields and ID. The seeded workload generator is dependency-free and emits integer metrics as stable JSON.

```sh
cargo test --manifest-path projects/llm-batch-scheduler/Cargo.toml
cargo clippy --manifest-path projects/llm-batch-scheduler/Cargo.toml --all-targets -- -D warnings
cargo run --quiet --manifest-path projects/llm-batch-scheduler/Cargo.toml -- benchmark --seed 7 --requests 1000 --policy earliest_deadline
```
