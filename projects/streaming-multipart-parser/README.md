# Streaming multipart parser

A small incremental parser for a single multipart body. Input begins with `--boundary\r\n`; each part has CRLF-delimited headers followed by an opaque byte payload; delimiters use `\r\n--boundary`, and the final delimiter is `--boundary--` ending in CRLF. The parser rejects malformed header lines, delimiter suffixes, and bytes after the closing delimiter.

`Parser::feed` accepts arbitrary chunks and calls its event callback synchronously. `Event::Data` borrows only the callback's current slice; consumers should write or process it before returning. Return `false` to pause after the current event; the returned `consumed` count indicates bytes accepted from the supplied chunk. Call `resume` when ready to continue. The parser stores no payload-sized buffer: internal storage is bounded by the configured header limit plus the delimiter lookbehind. `buffered_bytes` reports that storage.

Limits cover header bytes, part count, bytes per part, aggregate payload bytes, and boundary length. Header syntax is intentionally conservative: printable ASCII and tabs, with a colon on every line.

Run the split-position and malformed/limit fixture harness with:

```sh
cargo run --manifest-path projects/streaming-multipart-parser/Cargo.toml --offline --bin multipart-harness
```
