# Streaming Redactor

A standalone UTF-8 streaming redactor for email addresses, phone-like numbers, and `sk-`, `ghp_`, and `api_` secret tokens. Match detection uses absolute input byte spans. Output offset segments map unchanged or masked output byte ranges back to input ranges.

`Redactor::feed` accepts byte slices and returns only committed output. The configured lookbehind bounds undecided state, and feed calls reject chunks that exceed the combined lookbehind and output capacity. Call `finish` to flush remaining input and reject incomplete UTF-8.

The JSONL CLI reads `{"text":"..."}` records and emits one JSON object per line. Example invocation is `cargo run --manifest-path projects/streaming-redactor/Cargo.toml -- --chunk-size 7`.

Run checks with `cargo test --manifest-path projects/streaming-redactor/Cargo.toml --locked` and `cargo clippy --manifest-path projects/streaming-redactor/Cargo.toml --all-targets -- -D warnings`.
