# Incremental JSON parser

The library accepts a whitespace-separated stream of JSON values. `Parser::feed` can be called with arbitrary byte chunks and returns values as soon as they are complete; `Parser::finish` returns a final scalar value or a typed truncation error. `Limits` bounds nesting depth, input bytes, individual string token bytes, and retained top-level value bytes. Failures expose an `ErrorKind` and byte offset.

Run the JSONL CLI with `cargo run --manifest-path projects/incremental-json-parser/Cargo.toml -- [FILE] --chunk-size 1`. It reads stdin if FILE is omitted and prints one `{"index":N,"value":...}` JSONL record per parsed value. Use `--max-depth`, `--max-token-size`, `--max-input-size`, and `--max-value-size` to configure bounds.
