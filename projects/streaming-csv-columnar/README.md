# streaming-csv-columnar

A dependency-free Rust CSV scanner that tokenizes logical records incrementally, converts a schema-selected set of fields into typed nullable column buffers, and emits batches no larger than the configured row bound. A record may span physical lines when quoted; doubled quotes represent a literal quote. Malformed structure and oversized records fail with a record number, while conversion failures produce nulls and row-level diagnostics.

Run `cargo test --offline --manifest-path projects/streaming-csv-columnar/Cargo.toml` and strict lint with `cargo clippy --offline --manifest-path projects/streaming-csv-columnar/Cargo.toml --all-targets -- -D warnings`.

The benchmark generates a reproducible corpus with a fixed default seed:

```sh
cargo run --offline --release --manifest-path projects/streaming-csv-columnar/Cargo.toml -- --rows 100000 --seed 42
```

`generate --rows N --seed S` writes the matching corpus to stdout. `--input PATH` scans an existing CSV with the benchmark schema (`id,score,active,label`). Metadata includes byte and row counts, conversion counters, configured bounds, estimated column buffer bytes, and throughput. Timing varies by run; all other metadata is deterministic for a given input and configuration.
