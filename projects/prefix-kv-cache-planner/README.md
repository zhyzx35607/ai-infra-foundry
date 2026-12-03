# Prefix KV Cache Planner

A deterministic offline simulator for reusable prompt-prefix KV blocks. It estimates shared complete blocks, recomputed tokens, memory occupancy, avoided prefill work, and cache churn under LRU and cost-aware eviction.

## Workload format

The input is one bounded JSON document. `block_tokens` sets tokens per cache block; `capacity_blocks` sets the global resident-block capacity. `models` maps model names to `prefill_cost_per_token` (defaults to 1). Each request has a nondecreasing `timestamp`, a unique 1-256 byte `id`, a `model`, and integer token IDs.

Complete blocks only are cacheable. The block-prefix trie includes the model and every preceding token block in each identity, so prompts share blocks only while their complete prefixes match. A partial trailing block always requires recomputation. Reusable hits must form a continuous prefix from the first block because later K/V blocks depend on the preceding context. Trie identity metadata is separate from resident KV occupancy.

Limits are enforced before simulation: 64 MiB input, 100,000 requests, 1,000,000 tokens per request, 20,000,000 total tokens, and 128-byte model names. File and stdin reads stop after 64 MiB plus one byte. Input order is replay order; timestamps must be nondecreasing, and same-time requests retain file order.

## Run

```sh
cargo test --manifest-path projects/prefix-kv-cache-planner/Cargo.toml --offline
cargo clippy --manifest-path projects/prefix-kv-cache-planner/Cargo.toml --all-targets --offline -- -D warnings
cargo run --manifest-path projects/prefix-kv-cache-planner/Cargo.toml --offline -- --input projects/prefix-kv-cache-planner/workloads/synthetic.json --policy lru
```

The JSON report includes per-request block hits/misses and token recomputation, saved prefill work, aggregate block and token hit ratios, eviction count, and peak/final occupancy. Cost-aware eviction removes the block with the lowest estimated value (observed accesses, including cache hits, × prefill cost × block size), with deterministic LRU and trie-ID tie breaks. LRU evicts the least recently used block, with trie ID as the tie break.
