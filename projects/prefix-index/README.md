# prefix-index

A standalone concurrent token-prefix metadata index for serving systems. It maps exact token sequences to artifact descriptors; artifacts and KV storage remain outside the crate. `longest_prefix` returns the deepest still-valid artifact. Invalidation removes entries whose stored prefix begins with the supplied token sequence, so invalidating a parent clears its descendants while an exact child invalidation preserves its ancestors.

A mutex gives each operation a linearization point. Metadata and token-path bytes count against a caller-supplied budget. When an insertion needs space, the least-recently-used entry is evicted; ties are broken by artifact ID. A single entry larger than the whole budget is rejected without disturbing the index. Replacing an artifact ID updates its path. Lock poisoning is recovered so an earlier panic does not permanently disable metadata access.

```sh
cargo test --manifest-path projects/prefix-index/Cargo.toml --locked
cargo clippy --manifest-path projects/prefix-index/Cargo.toml --all-targets --locked -- -D warnings
cargo run --quiet --manifest-path projects/prefix-index/Cargo.toml -- replay --trace projects/prefix-index/fixtures/synthetic.jsonl
cargo run --quiet --manifest-path projects/prefix-index/Cargo.toml -- bench --corpus 5000 --sharing 256 --query-len 64 --queries 100
```

JSONL records use `insert`, `request`, and `invalidate` operations. Replay emits one JSON summary with hit count/depth, request reuse ratio, metadata memory, and eviction/invalidation counters. The benchmark uses deterministic generated corpus/query tokens, compares aggregate longest shared depth against a naive corpus scan, and reports timings separately; timing values are inherently machine-dependent.
