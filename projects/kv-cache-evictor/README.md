# KV Cache Evictor

A standalone deterministic simulator for request-level KV-cache eviction. Blocks have explicit memory units and belong to a typed request with deadline, remaining context, and recomputation cost. LRU evicts the least recently touched resident request; cost-aware ordering adds recomputation cost and deadline slack as stable tie breakers. Every eviction reports the victim, reclaimed blocks and memory, and reason.

Build and verify with `cargo test --manifest-path projects/kv-cache-evictor/Cargo.toml --locked` and `cargo clippy --manifest-path projects/kv-cache-evictor/Cargo.toml --all-targets --locked -- -D warnings`.

`generate --seed 7 --count 20 --capacity 16` emits JSONL with a header and events. `replay --input trace.jsonl --policy both` reads it (or reads stdin when input is omitted) and emits one JSON report per policy. Event types are `allocate`, `access`, and `release`; allocations may contain multiple blocks.
