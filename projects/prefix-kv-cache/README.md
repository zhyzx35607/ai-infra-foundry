# Prefix KV cache

Standalone Rust cache engine and simulator for reusable token prefixes. The library stores sequences in a compressed radix tree, returns the longest cached prefix, and pins entries through reference-counted leases. A bounded block manager admits entries and evicts unpinned entries using LRU or cost-aware saved-work-per-block ranking.

## Simulate a generated workload

```sh
cargo run --locked -- simulate --seed 7 --requests 1000 --capacity-blocks 64 --policy lru
```

The simulator prints one deterministic JSON object containing request count, prefix hits, saved token work, evictions, peak block occupancy, admissions, and rejections.

## Replay a trace

Use a JSON array of requests. Each request requires a token ID array and can specify its resident block count and recomputation cost. Missing values default to `ceil(tokens / 8)` and token count.

```json
[
  {"tokens": [1, 2, 3, 4], "blocks": 1, "cost": 4},
  {"tokens": [1, 2, 3, 4, 9]}
]
```

```sh
cargo run --locked -- simulate --capacity-blocks 32 --policy cost-aware --trace trace.json
```

## Compare policies

The benchmark replays one deterministic generated trace against both policies. `prefix-reuse` controls the probability of reusing a token family and `families` controls the number of possible shared prefixes. Capacity controls memory pressure.

```sh
cargo run --locked -- benchmark --seed 7 --requests 10000 --capacity-blocks 64 --prefix-reuse 0.75 --families 12
```

Smoke parameters are `--seed 7 --requests 1000 --capacity-blocks 32`.
