# model-artifact-attestor

A bounded, offline verifier for model artifact manifests. Version 1 records normalized relative file paths, byte sizes, an explicit digest algorithm (`sha256`), SHA-256 hex digests, and optional declared tensor name/dtype/shape/file claims. Paths are limited to 4096 UTF-8 bytes and reject absolute paths, parent traversal, backslashes, and duplicate entries; manifests are capped at 100,000 files and each streamed file at 1 TiB.

Canonical JSON sorts file entries by path and tensor claims by their complete values. The content root is `sha256:` plus SHA-256 of compact canonical JSON, including schema version and tensor metadata. The root field is omitted by design, avoiding self-reference.

```sh
cargo run --manifest-path projects/model-artifact-attestor/Cargo.toml -- validate manifest.json
cargo run --manifest-path projects/model-artifact-attestor/Cargo.toml -- verify ./model manifest.json
```

The CLI prints canonical JSON for `validate`, and a machine-readable discrepancy report for `verify`. Verification exits 0 on an exact match, 1 on discrepancies, and 2 for malformed manifests or operational errors. It performs no network access and streams files in fixed-size chunks.
