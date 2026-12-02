# Safetensors Integrity Auditor

Offline Rust library and CLI for structural validation of Safetensors files. The parser reads the 8-byte little-endian header length, bounds and parses the JSON header, then validates tensor metadata and data-region ranges without interpreting or allocating tensor payloads.

```sh
cargo run --offline --manifest-path projects/safetensors-integrity-auditor/Cargo.toml -- projects/safetensors-integrity-auditor/fixtures/valid.safetensors
cargo run --offline --manifest-path projects/safetensors-integrity-auditor/Cargo.toml -- model.safetensors --max-header-bytes 104857600 --max-tensors 1000000 --max-nesting 64
cargo run --offline --manifest-path projects/safetensors-integrity-auditor/Cargo.toml -- model.safetensors --shard-index model.safetensors.index.json
```

The report is deterministic JSON. Tensor records and diagnostics use stable ordering. Exit status is 0 for a valid file and index, 1 for integrity violations, and 2 for CLI or I/O errors. Header size, tensor count, and JSON nesting can be bounded with CLI options and `Limits` in the library API. Dtype sizes follow the Safetensors numeric and boolean dtype set. Diagnostics identify the file, tensor, and/or absolute byte offset where available.

Shard-index validation accepts the index bytes and a map from shard filenames to tensor-name sets. It checks both index-to-file and file-to-index consistency.

Fixtures are small synthetic files suitable for offline checks. `valid.safetensors` has a complete F32 tensor range, while `overlap.safetensors` contains intersecting ranges.
