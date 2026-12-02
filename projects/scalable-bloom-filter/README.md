# Scalable Bloom Filter

A seeded, deterministic scalable Bloom filter with geometric layer growth, per-layer false-positive allocation, JSON versioned serialization, and bitwise compatible merges.

Run tests and lint with:

```sh
cargo test --manifest-path projects/scalable-bloom-filter/Cargo.toml
cargo clippy --manifest-path projects/scalable-bloom-filter/Cargo.toml --all-targets -- -D warnings
```

Run the reproducible disjoint/overlap benchmark using `cargo run --release --manifest-path projects/scalable-bloom-filter/Cargo.toml -- bench --items 100000 --queries 100000 --overlap 0.2 --capacity 200000`. The capacity must fit the union in each corresponding layer for a bitwise merge; when a merged layer would exceed its capacity, merge returns an error because its bits cannot be redistributed. The benchmark checks all inserted keys and reports empirical and estimated false-positive rates, byte usage, and lookup throughput.
