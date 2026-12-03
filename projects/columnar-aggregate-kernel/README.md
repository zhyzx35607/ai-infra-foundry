# Columnar Aggregate Kernel

This dependency-free Rust crate implements null-aware group-by execution over
typed column batches. It includes integer and floating-point vectors, UTF-8
dictionary encoding, validity bitmaps, batch slicing, hash and sort-assisted
grouping, and a row-at-a-time reference evaluator.

Null keys form a group of their own. Aggregate inputs ignore nulls, except for
`CountRows`; `Count` and `DistinctCount` therefore follow SQL-style non-null
semantics. Integer sums retain exact `i128` results, while floating-point sums
and means use `f64`. Hash and sort execution emit the same deterministic key
order and stable key serialization. Optional row, group, and distinct-value
limits bound sort scratch and aggregate state; execution fails instead of
spilling or silently truncating results.

Run the correctness suite and lint checks with:

```sh
cargo test --manifest-path projects/columnar-aggregate-kernel/Cargo.toml
cargo clippy --manifest-path projects/columnar-aggregate-kernel/Cargo.toml --all-targets -- -D warnings
```

The release benchmark generates null-heavy, skewed, and high-cardinality
workloads, checks hash and sort output against the scalar evaluator, and prints
throughput and collision statistics:

```sh
cargo run --release --manifest-path projects/columnar-aggregate-kernel/Cargo.toml -- bench --rows 100000 --seed 7
```
