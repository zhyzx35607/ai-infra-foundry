# Bounded HPACK header codec

This crate implements the HPACK compression layer from RFC 7541. It handles the
static and per-direction dynamic tables, all field representations, HPACK integer
coding, Huffman strings, table-size updates, and never-indexed fields. It does not
parse HTTP/2 frames or reconstruct streams.

`Encoder` and `Decoder` are stateful and should be retained for each connection
direction. Use `Decoder::feed(fragment, end_headers)` to continue a block across
arbitrary input boundaries; completed fields are returned as they become
available. The default limits cap the dynamic table at 4096 bytes, expanded
header lists at 64 KiB, and compressed blocks at 1 MiB. Callers can set tighter
limits with `Limits`.

The encoder prefers exact indexed fields, inserts ordinary literals when they
fit the configured table, and uses Huffman strings when they are shorter. It
uses never-indexed literals for fields marked with `HeaderField::sensitive` and
for the common sensitive names `authorization`, `proxy-authorization`,
`cookie`, and `set-cookie`.

Run the focused test suite and executable RFC/round-trip corpus with:

```sh
cargo test
cargo run --release -- verify --rfc7541 --seed 47 --fragment-every-byte --malformed --json
```

The verifier checks RFC 7541 examples C.2, C.3, and C.4; generated sequences
across zero-sized and small tables; repeated dynamic entries; byte-by-byte
fragmentation; malformed indices, updates, Huffman data, and header expansion.
