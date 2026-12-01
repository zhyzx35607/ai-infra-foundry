# columnar-spill-engine

A standalone Rust primitive for aggregating typed columnar batches by one typed key column and summing an integer value column. Batch validation bounds row counts and total text-key bytes. Aggregation accounts for each distinct map entry using a documented conservative estimate; once the configured threshold is crossed it emits sorted, checksummed run files, then performs deterministic key-ordered merge and removes its temporary files on success or error.

Run a uniform or skewed generated workload and compare spill output with in-memory aggregation:

```sh
cargo run --release --manifest-path projects/columnar-spill-engine/Cargo.toml -- \
  --rows 100000 --groups 10000 --memory-bytes 65536 --distribution skewed
```

The CLI prints timings, spill count and bytes, peak accounted aggregation bytes, and confirms result equivalence. `memory_bytes` constrains the aggregation map; the input batch and final result are caller-owned. The decoder validates spill length, key length, type tags, sort order, record count, trailing bytes, and checksum before accepting a run.

```sh
cargo test --manifest-path projects/columnar-spill-engine/Cargo.toml
cargo clippy --manifest-path projects/columnar-spill-engine/Cargo.toml --all-targets -- -D warnings
```
