# prefix-compression

Standalone Rust tool for bounded JSONL prompt-trace ingestion, prefix indexing, and reproducible token-cache cost estimates. Each line is `{"id":"...","tokens":[...]}`. The radix index stores token edges in deterministic order, supports prefix/subtree counts, and emits a stable traversal.

Analysis visits requests in input order. Each request reuses its longest prefix observed in earlier requests; all remaining tokens add to estimated cache occupancy. Bytes are estimated as unique cached tokens times `--bytes-per-token` (default 4). This is a token-capacity model, not a runtime allocator measurement.

```sh
cargo test --manifest-path projects/prefix-compression/Cargo.toml
cargo clippy --manifest-path projects/prefix-compression/Cargo.toml --all-targets -- -D warnings
cargo run --quiet --manifest-path projects/prefix-compression/Cargo.toml -- analyze --trace projects/prefix-compression/fixtures/shared.jsonl
cargo run --quiet --manifest-path projects/prefix-compression/Cargo.toml -- synthetic --requests 100 --length 128 --shared-prefix 32 --branches 8 --seed 42
```

The JSONL reader bounds each line and rejects empty IDs/sequences, duplicate IDs, malformed JSON, and oversized token lists. Synthetic requests are deterministic for a given seed and configuration.
