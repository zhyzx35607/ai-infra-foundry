# Prefix cache policy simulator

A deterministic trace-driven simulator over abstract prompt-prefix entries. It models exact prefix identity, token length, arrival time, and positive request weight; it does not implement trie storage or partial-prefix lookup.

`cargo run --offline -- generate 1000 trace.jsonl` creates a bounded seeded trace. `cargo run --offline -- simulate trace.jsonl 4096` prints one stable JSON report per policy (LRU, frequency-aware, size-aware). Admission is unconditional for LRU, requires a future repeat for frequency-aware, and caps admitted entries at half capacity for size-aware. Eviction uses least recent use, least frequency with recency tie-break, or frequency-times-size utility with recency tie-break. Service cost charges token length times weight on misses and charges only uncached tokens on hits. Capacity is measured in tokens.

Run `cargo test --offline`, `cargo fmt --check`, and `cargo clippy --offline --all-targets -- -D warnings`.
