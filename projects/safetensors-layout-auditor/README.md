# Safetensors Layout Auditor

A bounded structural checker for safetensors files. It reads the 8-byte little-endian header length and at most the configured header limit, parses the JSON header, then audits tensor metadata and payload ranges using file size only. Tensor payload bytes are never read.

Run `cargo run --manifest-path Cargo.toml -- artifact.safetensors`. JSON reports use schema version 1 and include per-tensor dtype, shape, offsets, expected byte size, span length, diagnostics, and aggregate payload accounting. Exit codes are `0` for valid, `1` for suspicious layout findings such as alignment or gaps, and `2` for malformed input. Options are `--max-header`, `--max-tensors`, `--max-metadata`, `--max-rank`, and `--max-nesting`. Defaults are 16 MiB header, 100,000 tensors, 1 MiB metadata, rank 64, and nesting depth 8.

Generate synthetic fixtures with `python3 fixtures/generate.py`. This creates valid, overlapping, gapped, length-mismatched, overflowing-shape, duplicate-name, truncated-payload, truncated-header, oversized-header, and invalid-JSON files under `fixtures/generated/`. The oversized-header fixture can be checked with `--max-header 1024`. Generated files are local test artifacts and should not be committed.
