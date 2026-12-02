# Columnar Query Core

A small typed columnar execution library with checked batch construction, validity masks, vectorized comparisons and boolean expressions, null tests, stable selection vectors, and projection. `AND` and `OR` follow SQL three-valued logic. Null rows are excluded from filter selection.

Run newline-delimited query objects with `cargo run --manifest-path projects/columnar-query-core/Cargo.toml --bin columnar-query`. Each object contains `batch_size`, `columns` (the projected column names), `filter` (an expression), `data` (a map of typed arrays), and optional `validity` maps. Types are tagged, for example `{"type":"i64","values":[1,2,3]}`. Predicates use `{"op":"compare","column":"x","cmp":"gt","value":{"type":"i64","value":1}}`. The JSONL output includes scanned and selected row counts, scan/filter/projection nanosecond timings, and projected rows.

Run tests and strict linting with:

```sh
cargo test --manifest-path projects/columnar-query-core/Cargo.toml
cargo clippy --manifest-path projects/columnar-query-core/Cargo.toml --all-targets -- -D warnings
cargo bench --manifest-path projects/columnar-query-core/Cargo.toml --bench filter
```

The benchmark uses deterministic integer values and validity masks, asserts matching selected counts, and prints timings for three batch sizes and null densities of 0%, 10%, and 50%.
