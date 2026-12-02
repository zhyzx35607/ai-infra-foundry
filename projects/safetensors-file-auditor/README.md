# Safetensors File Auditor

A bounded, payload-agnostic auditor for local safetensors files. It reads only the 8-byte little-endian header length and bounded JSON header, validates metadata and tensor spans, then optionally streams the data region through SHA-256. It never allocates tensor payloads.

```sh
cargo run --manifest-path projects/safetensors-file-auditor/Cargo.toml -- --hash-data model.safetensors
```

Options `--max-header`, `--max-tensors`, `--max-metadata-entries`, and `--max-metadata-bytes` configure resource limits. Output is one deterministic JSON object; malformed file contents appear as findings, while local I/O failures are reported on stderr.

```sh
cargo test --manifest-path projects/safetensors-file-auditor/Cargo.toml
cargo clippy --manifest-path projects/safetensors-file-auditor/Cargo.toml --all-targets -- -D warnings
```
