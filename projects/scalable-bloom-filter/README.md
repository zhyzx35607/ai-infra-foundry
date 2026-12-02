# Scalable Bloom Filter

A seeded, deterministic scalable Bloom filter with geometric layer growth, per-layer false-positive allocation, versioned serialization, and bitwise compatible merges.

The sizing command uses `m = ceil(-n ln(p) / ln(2)^2)` and `k = round((m/n) ln(2))`. The seeded test checks 50,000 absent keys against a 1% target with a documented 0.5 percentage-point tolerance. Serialized files use an `SBF1` envelope with payload length and FNV-1a corruption detection (not authentication); deserialization is capped at 64 MiB and 64 layers.

```sh
cargo run --manifest-path projects/scalable-bloom-filter/Cargo.toml -- size --capacity 10000 --fpp 0.01
cargo run --manifest-path projects/scalable-bloom-filter/Cargo.toml -- new --file filter.sbf --capacity 10000 --fpp 0.01
cargo run --manifest-path projects/scalable-bloom-filter/Cargo.toml -- insert --file filter.sbf item-a item-b
cargo run --manifest-path projects/scalable-bloom-filter/Cargo.toml -- contains --file filter.sbf item-a item-c
```

Run tests and lint with:

```sh
cargo test --manifest-path projects/scalable-bloom-filter/Cargo.toml
cargo clippy --manifest-path projects/scalable-bloom-filter/Cargo.toml --all-targets -- -D warnings
```

Run the reproducible disjoint/overlap benchmark using `cargo run --release --manifest-path projects/scalable-bloom-filter/Cargo.toml -- bench --items 100000 --queries 100000 --overlap 0.2 --capacity 200000`. The capacity must fit the union in each corresponding layer for a bitwise merge; when a merged layer would exceed its capacity, merge returns an error because its bits cannot be redistributed. The benchmark checks all inserted keys and reports empirical and estimated false-positive rates, byte usage, and lookup throughput.
