# TLS Record and Flight Analyzer

`tls-record-flight-analyzer` frames TLS byte streams without decrypting them,
reassembles handshake messages carried in plaintext handshake records, and
groups completed handshake messages into directional flights. TLS 1.0 through
TLS 1.3 use a five-byte record header; the analyzer retains the legacy version
field (including TLS 1.3 compatibility values) and uses the header length to
frame records. Encrypted TLS 1.3 handshake traffic is reported as encrypted
application data and cannot be inspected by this offline analyzer.

The library's `Analyzer` accepts incremental chunks in capture order. Pass a
direction with every chunk so partial record and handshake state remains
separate for client-to-server and server-to-client streams. A record direction
change closes the current flight; consecutive handshake messages in a
direction form one flight. Summaries include record sizes, per-direction
stream offsets, handshake types, record fragmentation, and diagnostics for unknown handshake types and
truncated records or messages.

The `tls-flight` command reads one selected-direction stream from standard
input and emits one JSON summary. Binary input is the default; use `--encoding
hex` for whitespace-tolerant hexadecimal text. Limits are configurable with
`--max-record-size`, `--max-message-size`, and `--max-total-input`. To bound
summary growth for streams containing many tiny records or messages, also use
`--max-record-count` and `--max-handshake-message-count`.

```sh
cargo run --offline --manifest-path projects/tls-record-flight-analyzer/Cargo.toml --bin tls-flight -- --encoding hex < projects/tls-record-flight-analyzer/fixtures/fragmented-handshake.hex
cargo run --offline --manifest-path projects/tls-record-flight-analyzer/Cargo.toml --bin tls-flight -- < projects/tls-record-flight-analyzer/fixtures/client-hello.bin
```

Fixtures cover a handshake spanning records, multiple messages in one record,
truncated record and handshake data, and an oversized declared record length.
Input is parsed in bounded chunks. The oversized fixture intentionally exits
with an error before waiting for or allocating the declared payload. Any
framing or configured-size error aborts that analyzer instance; later feeds
are rejected instead of continuing with partial state.
