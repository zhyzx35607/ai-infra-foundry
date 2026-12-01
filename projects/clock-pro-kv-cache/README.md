# Clock-Pro KV Cache

A standalone weighted, sharded in-memory cache. Each shard is protected by a mutex and uses referenced hot/cold resident entries plus bounded test entries. Ghost hits promote a re-admitted key and adjust the shard's hot target. Capacity is divided across shards, with remainders assigned in shard order.

`Cache::new(shards, capacity, ghost_limit)` clamps zero shards to one. `put` returns `false` for zero-weight or over-capacity entries and `true` when admitted. Resize evicts until resident weight fits. `get` clones a value, `remove` deletes either a resident or ghost key, and metrics are aggregated over shards.

Replay JSONL operations from standard input. Each input line is an object such as `{"op":"put","key":"k","value":"v","weight":1}`, `{"op":"get","key":"k"}`, `{"op":"remove","key":"k"}`, or `{"op":"resize","capacity":128}`. Start the CLI with `cargo run --manifest-path projects/clock-pro-kv-cache/Cargo.toml --offline --bin clock-pro-cache -- 1024 16`. It emits one JSON result per operation.

Run deterministic scan, skewed, and mixed workloads against an LRU baseline with `cargo run --manifest-path projects/clock-pro-kv-cache/Cargo.toml --offline --bin cache-bench`. The benchmark uses a fixed seed and reports hit counts, evictions, ghost peak, final size, and basic insertion/read consistency.
