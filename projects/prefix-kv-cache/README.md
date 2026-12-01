# Prefix KV cache

Standalone Rust simulator for reusable prompt prefixes. The library stores cached token sequences in a compressed radix trie, pins active lookup results through leases, and applies bounded block admission with LRU or cost-aware eviction. Cost-aware ranking divides saved-token cost by the number of resident blocks.

## Commands

```sh
cargo run --locked -- simulate --seed 7 --requests 1000 --capacity-blocks 64 --policy lru
cargo run --locked -- benchmark --seed 7 --requests 10000 --capacity-blocks 64
```

The benchmark smoke parameters are `--seed 7 --requests 1000 --capacity-blocks 32`. JSON output reports requests, prefix hits, saved token work, eviction count, admissions, rejections, and peak block occupancy. Synthetic requests share deterministic family prefixes derived from the seed.
