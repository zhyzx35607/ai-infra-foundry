# Rust Build Impact Planner

Analyzes a bounded `cargo metadata --format-version 1` JSON document and a change set, then emits deterministic conservative and fingerprint-aware invalidation plans. It accepts metadata saved locally; fixture verification and operation do not invoke Cargo or use the network.

```sh
cargo test --offline --manifest-path Cargo.toml
cargo clippy --offline --manifest-path Cargo.toml --all-targets -- -D warnings
cargo run --offline --manifest-path Cargo.toml -- fixtures/graph.json fixtures/changes-source.json
```

Change sets accept package IDs or target source paths in `sources`, package IDs in `manifests`, a package-ID-to-feature-array map in `features`, and an optional `compiler_version`. `--max-bytes` bounds metadata reads (default 8 MiB). Package dependency propagation emits cause chains and cycle diagnostics. The fingerprint-aware estimate assumes source edits can be content-checked by target while manifest, feature, and compiler changes invalidate all affected targets; estimated work units are explicitly heuristic (100 conservative, 50 reusable).
