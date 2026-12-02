# Streaming JSON Projector

`streaming-json-projector` validates JSON incrementally and returns only selected paths. It supports JSON Pointer-like slash paths (`/user/name`), numeric array indices, and `*` for all array elements. Wildcard matches are returned as arrays in input order. Duplicate object keys use last-key-wins semantics and emit a diagnostic; absent selectors emit `missing_path`.

The parser enforces maximum nesting depth, scalar/string token bytes, and total input bytes. It reports malformed input with a byte offset and includes bytes read and largest token buffer in successful results. Skipped values are parsed for validity and limits, but the parser currently constructs a temporary serde value for each subtree; thus the implementation is incremental over input but does not yet guarantee memory proportional only to selected paths.

Run `cargo run --offline -- json file.json /user/name /items/*/id`. JSONL mode processes one record per line with `jsonl` in place of `json`.
