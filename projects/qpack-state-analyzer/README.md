# QPACK State Analyzer

A dependency-free, deterministic JSONL analyzer for bounded QPACK dynamic-table state. Each input line is a JSON object with `version: 1`, an `id`, optional `limits`, and an `events` array. Events model `set_capacity`, `insert`, `duplicate` (zero-based relative index), `insert_count_increment`, and `header_block`. Header references use `{ "kind":"absolute", "index":N }` or `{ "kind":"relative", "index":N }`; absolute indexes are one-based insertion counts and relative index zero addresses the newest entry.

The analyzer reports each state transition's provenance, resident entries and occupancy (RFC entry size: name bytes + value bytes + 32), blocked streams, unresolved references, and structured diagnostics. Limits include `max_events`, `max_capacity`, `max_string_bytes`, `max_references`, and `max_blocked_streams`; parser depth and node count are also capped. Malformed JSON emits a single bounded diagnostic and processing continues with the next line.

This event representation focuses on dynamic-table state and references; it does not decode HPACK-style Huffman strings, static table indexes, or every QPACK field-line instruction. `decode_prefixed_integer` separately provides checked bounded decoding of the QPACK prefixed-integer primitive.

```sh
cargo run --offline --manifest-path projects/qpack-state-analyzer/Cargo.toml < projects/qpack-state-analyzer/traces/valid.jsonl
for trace in projects/qpack-state-analyzer/traces/*.jsonl; do cargo run --offline --quiet --manifest-path projects/qpack-state-analyzer/Cargo.toml < "$trace"; done
cargo test --offline --manifest-path projects/qpack-state-analyzer/Cargo.toml
cargo clippy --offline --manifest-path projects/qpack-state-analyzer/Cargo.toml --all-targets -- -D warnings
```
