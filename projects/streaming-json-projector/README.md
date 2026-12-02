# Streaming JSON Projector

`streaming-json-projector` validates JSON incrementally and returns values for compiled slash-path selectors. Numeric components select array indices, while `*` selects every array element. Wildcard matches are returned as arrays in input order. Duplicate object keys use last-key-wins semantics and produce a `duplicate_key` diagnostic. Absent selectors produce `missing_path`.

The parser retains only selected subtrees and bounded token buffers. It enforces maximum nesting depth, scalar/string token bytes, and total input bytes. Results report bytes read and the largest token buffer. JSONL mode processes one line at a time, with independent limits and diagnostics per record.

```sh
cargo run --manifest-path projects/streaming-json-projector/Cargo.toml -- json file.json /user/name /items/*/id
cargo run --manifest-path projects/streaming-json-projector/Cargo.toml -- jsonl events.jsonl /event/type
```
