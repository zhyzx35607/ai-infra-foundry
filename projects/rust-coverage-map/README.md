# Rust Source-to-Coverage Mapping Engine

The `rust-coverage-map` CLI joins LLVM `llvm-cov export` JSON records with Rust source files. It emits one deterministic JSON document containing per-file line and region summaries, sorted region records, and structured diagnostics.

```text
cargo run -- coverage.json ./src
```

The source root is recursively scanned for `.rs` files. Coverage paths are normalized by converting separators and resolving `.` and `..` components. File identities are stable FNV-1a hashes of normalized paths. Region status is `covered`, `uncovered`, `skipped`, or `unmapped`. Missing source mappings produce `unmapped_region` diagnostics, while out-of-range source lines produce `line_out_of_range` diagnostics. Nonempty `expansions` arrays mark regions as macro-expanded, and build/output/generated path segments mark generated sources.

Coverage JSON is bounded to 64 MiB by default. An optional third CLI argument overrides the byte limit. Run behavioral tests and strict linting with `cargo test` and `cargo clippy --all-targets -- -D warnings`.
