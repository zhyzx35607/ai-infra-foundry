# Token Offset Alignment

Tokenizer-independent byte-coordinate alignment types, incremental UTF-8 assembly, normalization mapping, and a JSONL validator.

Each input line has `source_bytes` and `tokens`. Tokens have `id`, `text`, and `offset`. Offsets are tagged objects, for example `{"status":"valid","span":{"start":0,"end":2}}`, `{"status":"invalid"}`, or `{"status":"unavailable"}`. The CLI emits one JSON validation report per input line. Valid byte ranges are half-open and measured against original UTF-8 bytes.

Run with `cargo run --manifest-path projects/token-offset-alignment/Cargo.toml < input.jsonl`.
