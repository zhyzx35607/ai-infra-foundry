# QPACK Table Analyzer

Offline bounded decoder for QPACK encoder and decoder instruction streams. Input is one JSON document containing numeric byte arrays for `encoder` and `decoder`, a configured `max_capacity`, optional `max_instructions`, and optional header `sections`. Section references are one-based absolute insertion indexes. Dynamic entry size is the encoded name length plus value length plus 32 bytes. Huffman-coded literals are measured by encoded octets because the analyzer tracks compression state rather than decoded header text.

Encoder stream support covers Insert With Name Reference, Insert Without Name Reference, Set Dynamic Table Capacity, and Duplicate. Decoder stream support covers Section Acknowledgment, Stream Cancellation, and Insert Count Increment. Each transition records its stream offset and resulting table state. Diagnostics identify malformed/truncated input, limits, invalid references, and sections awaiting inserts.

```sh
cargo test --offline --manifest-path projects/qpack-table-analyzer/Cargo.toml
cargo run --offline --quiet --manifest-path projects/qpack-table-analyzer/Cargo.toml -- projects/qpack-table-analyzer/fixtures/valid.json
cargo run --offline --quiet --manifest-path projects/qpack-table-analyzer/Cargo.toml -- projects/qpack-table-analyzer/fixtures/invalid.json
cargo fmt --manifest-path projects/qpack-table-analyzer/Cargo.toml -- --check
cargo clippy --offline --manifest-path projects/qpack-table-analyzer/Cargo.toml --all-targets -- -D warnings
```
