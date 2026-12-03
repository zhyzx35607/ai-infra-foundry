# Safetensors Integrity Auditor

Offline Rust library and CLI for structural validation of Safetensors files. The CLI reads the 8-byte little-endian header length and at most the configured header limit; it obtains the file size from metadata and never reads tensor payload bytes. The parser validates tensor names, metadata, dtype, shape-derived byte length, offsets, complete data coverage, and non-overlapping ranges.

```sh
cargo run --offline --manifest-path projects/safetensors-integrity-auditor/Cargo.toml -- projects/safetensors-integrity-auditor/fixtures/valid.safetensors
cargo run --offline --manifest-path projects/safetensors-integrity-auditor/Cargo.toml -- model.safetensors --max-header-bytes 104857600 --max-tensors 1000000 --max-nesting 64
cargo run --offline --manifest-path projects/safetensors-integrity-auditor/Cargo.toml -- model.safetensors --shard-index model.safetensors.index.json
```

JSON is the default output and is deterministic for a given input and path. Tensor records and diagnostics use stable ordering. Range findings include a byte_range field as an absolute file byte interval; tensor start and end fields remain offsets relative to the data region. Exit status is 0 for a valid file and index, 1 for integrity violations, and 2 for CLI or I/O errors.

Pass --summary for a compact human-readable result instead of JSON.

Shard-index validation accepts the index bytes and a map from shard filenames to tensor-name sets. It checks both index-to-file and file-to-index consistency.

Header size, tensor count, metadata value size, and JSON nesting can be bounded with CLI options and Limits in the library API. The metadata limit counts its encoded JSON value bytes. inspect_sized accepts the prefix and header bytes plus a separately obtained file size, so callers can avoid loading tensor payloads.

Fixtures are small synthetic files suitable for offline checks and cover valid content, invalid JSON, truncation, shape overflow, overlapping ranges, and excessive headers.
