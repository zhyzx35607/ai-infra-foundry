# OCI Layer Auditor

This standalone Rust crate audits a local OCI image layout. It verifies SHA-256 blob digests and descriptor sizes, streams tar layers in application order, and reconstructs the effective regular-file and symlink namespace without extracting members to disk.

```sh
cargo run --locked -- --layout ./oci-layout-dir --fail-on-findings
```

The CLI writes one deterministic JSON report to standard output. Findings include payload replacement, duplicate paths, file and symlink namespace conflicts, and layer growth above an optional policy threshold. `--fail-on-findings` returns status 1 when any finding is present. Invalid layouts, malformed archives, and exceeded safety limits also return status 1.

Resource limits can be set with `--max-manifest-bytes`, `--max-compressed-bytes`, `--max-expanded-bytes`, `--max-entries`, `--max-path-bytes`, and `--max-compression-ratio`. Use `--max-layer-growth-bytes` to flag expanded layer streams above a policy threshold.

The committed fixtures under `tests/fixtures` cover ordered replacement, ordinary and opaque whiteouts, symlink path conflicts, malformed tar data, deterministic JSON, and expansion limits.

```sh
cargo test --locked
cargo clippy --all-targets -- -D warnings
```
