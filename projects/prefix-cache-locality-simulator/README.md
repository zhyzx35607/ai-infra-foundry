# Prefix Cache Locality Simulator

A deterministic request-trace simulator for shared prompt-prefix caches. Cache identity is the exact sequence of token strings. Requests are sorted by ascending arrival time, with input order preserved for ties.

Each JSONL record has `id`, `arrival`, and `tokens`. Optional `prompt_tokens` limits the cache-visible prompt length and the amount of work counted. Trace ingestion is bounded with `--max-requests` (default 100,000, hard maximum 1,000,000). Token arrays are bounded to 1,000,000 entries per request.

The LRU policy admits every request prompt that fits and evicts the least recently used prompt prefix until it fits. Admission-aware policy admits a prompt only when it is a cache hit or the remaining trace contains a request with that exact token prefix. A hit reuses the longest cached prefix of the prompt. `bypassed` counts requests that were neither reusable nor admitted, including prompts that exceed capacity. Capacity, peak/final occupancy, evictions, evicted tokens, per-request outcomes, reused tokens, and estimated prefill tokens avoided are reported.

```sh
cargo run --manifest-path projects/prefix-cache-locality-simulator/Cargo.toml --offline -- synthetic --count 1000 --seed 42 --capacity 64
cargo run --manifest-path projects/prefix-cache-locality-simulator/Cargo.toml --offline -- sweep --count 1000 --seed 42
cargo run --manifest-path projects/prefix-cache-locality-simulator/Cargo.toml --offline -- simulate --capacity 64 trace.jsonl
cargo test --manifest-path projects/prefix-cache-locality-simulator/Cargo.toml --offline
cargo clippy --manifest-path projects/prefix-cache-locality-simulator/Cargo.toml --offline -- -D warnings
```

The `sweep` command compares both policies at capacities 0, 8, 16, 32, 64, and 128. Output is one JSON object per policy/capacity pair. Synthetic traces are deterministic for a given count and seed.
