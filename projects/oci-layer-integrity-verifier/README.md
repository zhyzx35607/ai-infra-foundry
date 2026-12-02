# OCI Layer Integrity Verifier

A bounded offline verifier for OCI image layouts. It checks descriptor sizes and SHA-256 digests for manifests, config, and supported uncompressed or gzip layer blobs; streams tar members without extracting to disk; applies ordinary and opaque whiteouts; and reports path collisions, duplicates, and namespace conflicts in deterministic JSON.

```sh
cargo run --offline --manifest-path Cargo.toml -- --layout ./oci-layout-dir --fail-on-findings
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings
```

Limits can be configured with `--max-manifest-bytes`, `--max-compressed-bytes`, `--max-expanded-bytes`, `--max-entries`, `--max-path-bytes`, and `--max-compression-ratio`. Set `--max-layer-growth-bytes` to emit a policy finding; `--fail-on-findings` makes findings return status 1.
