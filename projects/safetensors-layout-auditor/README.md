# Safetensors Layout Auditor

A bounded structural checker for safetensors files. It reads the 8-byte little-endian header length and at most the configured header limit, parses the JSON header, then audits tensor metadata and file ranges using seeks and file size only. Tensor payload bytes are never read.

Run `cargo run --manifest-path Cargo.toml -- artifact.safetensors`. JSON reports use schema version 1. Exit codes are `0` for valid, `1` for suspicious (for example alignment or unclaimed gaps), and `2` for malformed input or read errors. Limits are configurable with `--max-header`, `--max-tensors`, and `--max-metadata` (bytes except tensor count). Defaults are 16 MiB, 100,000 tensors, and 1 MiB metadata; maximum tensor rank is 64.

The fixture generator writes synthetic files to `fixtures/generated/`: `python3 fixtures/generate.py`. Exercise the binary with `cargo run -- artifact.safetensors`; generated outputs are local test artifacts and should not be committed.
