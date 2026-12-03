# QPACK Table Analyzer

This offline analyzer replays bounded QPACK encoder and decoder instruction streams, reports dynamic-table transitions, and accounts for field sections waiting on inserts. The CLI accepts a JSON document with numeric byte arrays named `encoder` and `decoder`, optional `max_capacity`, `max_instructions`, and `max_stream_bytes` limits, and optional section metadata. The JSON document itself is capped at 8 MiB.

Encoder instructions include Insert With Name Reference, Insert Without Name Reference, Set Dynamic Table Capacity, and Duplicate. Decoder instructions include Section Acknowledgment, Stream Cancellation, and Insert Count Increment. Literal strings support the HPACK Huffman coding used by QPACK; entry sizes use decoded name and value lengths plus 32 bytes. Static-table name references use the RFC 9204 table. Section `references` are one-based absolute insertion indexes to keep existing fixtures readable. `encoder_offset` optionally places a section at an encoder-stream byte boundary; when omitted, the section arrives after the encoder stream. A section that arrives before its Required Insert Count is diagnosed as blocked and is marked unblocked at the instruction that supplies the final insert.

The report records instruction offsets, table occupancy and capacity, insert and known-received counts, resident entries, final blocked stream IDs, and diagnostics with stream IDs and Required Insert Counts where applicable. The decoder stream is analyzed after the encoder stream, so its acknowledgments update known-received accounting but do not establish cross-stream wall-clock ordering.

Run the offline checks from the repository root:

```sh
cargo test --offline --manifest-path projects/qpack-table-analyzer/Cargo.toml
cargo run --offline --quiet --manifest-path projects/qpack-table-analyzer/Cargo.toml -- projects/qpack-table-analyzer/fixtures/valid.json
cargo run --offline --quiet --manifest-path projects/qpack-table-analyzer/Cargo.toml -- projects/qpack-table-analyzer/fixtures/invalid.json
cargo fmt --manifest-path projects/qpack-table-analyzer/Cargo.toml -- --check
cargo clippy --offline --manifest-path projects/qpack-table-analyzer/Cargo.toml --all-targets -- -D warnings
```
