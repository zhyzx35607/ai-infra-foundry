# Protobuf Wire Inspector

Decode Protocol Buffers wire data without a schema. The parser preserves byte offsets and returns typed errors for malformed tags, varints, lengths, groups, and configured resource limits.

```sh
cargo run --manifest-path projects/protobuf-wire-inspector/Cargo.toml -- < payload.bin
printf '0801' | cargo run --manifest-path projects/protobuf-wire-inspector/Cargo.toml -- --hex
```

Options are `--hex`, `--jsonl`, `--max-bytes N`, `--max-depth N`, `--max-fields N`, and `--max-payload N`. JSONL accepts one JSON object per line with a `hex` string when `--hex` is set, or a `data` byte array otherwise. Each record produces an independent JSON result. Hex accepts whitespace and underscores between byte pairs.

The default limits are 16 MiB input, 64 group levels, 1,000,000 fields, and 8 MiB per length-delimited payload. Group recursion also has a fixed safety ceiling of 256 levels. Spans use half-open byte offsets; field spans include their tag and value, while value spans identify the encoded value (or payload bytes for length-delimited fields).
