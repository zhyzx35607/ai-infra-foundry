# columnar-cache

A self-contained local Rust cache for reusable columnar transformations. Requests are keyed by SHA-256 over a namespace, schema version, and deterministic encoding of JSON inputs (object key order is normalized). Each immutable per-key segment contains a format magic, payload length, CRC-32, and serialized columnar record. Segments are synced before atomic publication; startup scans segments and isolates truncated or invalid frames.

The in-process index is synchronized and uses LRU eviction under a byte budget. Returned `PinnedRecord`s keep an entry from eviction until dropped. No service or database is required.

```sh
cargo test --manifest-path projects/columnar-cache/Cargo.toml
cargo run --release --manifest-path projects/columnar-cache/Cargo.toml -- --store /tmp/cache --budget 1073741824 bench --records 100 --columns 8 --rows 1000
cargo run --manifest-path projects/columnar-cache/Cargo.toml -- --store /tmp/cache inspect
cargo run --manifest-path projects/columnar-cache/Cargo.toml -- --store /tmp/cache verify
cargo run --manifest-path projects/columnar-cache/Cargo.toml -- --store /tmp/cache compact
```

The benchmark reports hit/miss counts, recomputations, bytes read, throughput, elapsed time, and process resident memory where `/proc` is available. Run it twice against the same store to measure cache-hit behavior.
