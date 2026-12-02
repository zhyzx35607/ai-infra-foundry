# Paged KV-cache allocation simulator

A deterministic, GPU-free simulator for paged key/value cache allocation. Requests arrive with prompt tokens, may grow by generated tokens, and release their pages on completion. First-fit and best-fit choose different free-page orders, making allocation outcomes reproducible against the same event stream.

## JSONL format

The first line contains `{"type":"header","config":{"block_size":16,"capacity_blocks":128}}`. Remaining lines are tagged `arrive`, `grow`, or `complete` events. Arrival provides `prompt_tokens`, `max_generation_tokens`, and `lifetime`. Growth beyond the declared maximum is rejected. Capacity failures leave the existing allocation unchanged and are reported with reason `capacity_exhausted`.

## Commands

```sh
cargo run --manifest-path projects/kv-cache-allocator-sim/Cargo.toml -- generate --seed 42 --requests 30 > /tmp/workload.jsonl
cargo run --manifest-path projects/kv-cache-allocator-sim/Cargo.toml -- replay --input /tmp/workload.jsonl --policy both
cargo run --manifest-path projects/kv-cache-allocator-sim/Cargo.toml -- replay --input projects/kv-cache-allocator-sim/traces/policy-difference.jsonl
```

Replay writes one JSON object per policy. Each contains the stable event summary and metrics. Fragmentation is the time-integral of allocated page capacity minus live tokens. Active-token capacity is exposed as peak active tokens, with active-token-steps for utilization comparison.
