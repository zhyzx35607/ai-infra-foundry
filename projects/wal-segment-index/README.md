# WAL Segment Index

A standalone, read-only Rust model for sparse indexes over append-only WAL segments. A manifest contains ordered, non-overlapping segments; records carry monotonically increasing sequence numbers, timestamps, byte offsets, and encoded lengths. Validation rejects empty or malformed segments, gaps/overlaps between sequence ranges, and records outside segment bounds.

`SparseIndex::build` supports fixed record stride and byte-budget sampling. Sequence and timestamp lookups return the segment, indexed byte range, records scanned from the preceding sample, and estimated bytes read. Memory accounting measures serialized entry-field storage. The CLI creates deterministic synthetic records, compares both policies, checks every sequence lookup against the full-record oracle, and emits JSON metrics.

```sh
cargo test --manifest-path projects/wal-segment-index/Cargo.toml --offline
cargo clippy --manifest-path projects/wal-segment-index/Cargo.toml --all-targets --offline -- -D warnings
cargo run --manifest-path projects/wal-segment-index/Cargo.toml --offline -- --records 10000 --seed 42
```
