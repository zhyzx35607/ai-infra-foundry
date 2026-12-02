# Prefix KV Cache Planner

A deterministic offline simulator for reusable prompt-prefix KV blocks. It accounts for exact token identity, per-model cache isolation, incomplete trailing blocks, memory pressure, and avoided prefill work under LRU and cost-aware eviction.

## Workload format

The input is one bounded JSON document. `block_tokens` sets tokens per cache block; `capacity_blocks` sets the cache's global block capacity. `models` maps model names to `prefill_cost_per_token` (defaults to 1). Each request contains a nondecreasing `timestamp`, unique `id`, `model`, and an array of integer token IDs. Complete blocks only are cacheable; each block key contains the model and the entire token prefix ending at that block. Thus prompts with a common prefix share blocks, while matching tokens after a divergence do not.

Limits are enforced before simulation: 64 MiB input, 100,000 requests, 1,000,000 tokens per request, 20,000,000 total tokens, and 128-byte model names. Input request order is replay order; timestamps must be nondecreasing and break no ties, so same-time requests retain file order.

## Run

```sh
cargo test --manifest-path projects/prefix-kv-cache-planner/Cargo.toml --offline
cargo clippy --manifest-path projects/prefix-kv-cache-planner/Cargo.toml --all-targets --offline -- -D warnings
cargo run --manifest-path projects/prefix-kv-cache-planner/Cargo.toml --offline -- --input projects/prefix-kv-cache-planner/workloads/synthetic.json --policy lru
```

The JSON report includes per-request complete-block hit/miss and token recomputation counts, saved prefill work, aggregate block and token hit ratios, eviction count, and peak/final occupancy. Cost-aware eviction removes the entry with the lowest accumulated avoided-work value (`uses × model prefill cost × block size`), with deterministic LRU/key tie breaks. LRU evicts the least recently used entry, with the cache key as tie break.
