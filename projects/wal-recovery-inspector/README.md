# WAL Recovery Inspector

A read-only analyzer for a compact framed WAL format. The scanner validates framing and checksums, identifies sequence gaps and torn tails, and reports the last valid commit boundary. Input files are only opened for reading by `inspect`.

## Format version 1

The 12-byte file header is `FWAL`, version byte `1`, three zero reserved bytes, and a little-endian 32-bit FNV-1a checksum over the first eight bytes. Records contain a little-endian 64-bit sequence number, one-byte type (`1` for data and `255` for commit), a little-endian 32-bit payload length, payload bytes, and a little-endian 32-bit FNV-1a checksum over the record header and payload. Payloads are limited to 1 MiB. Commit records require empty payloads. Sequence numbers begin at one and increase by one.

The checksum detects accidental corruption and does not provide authenticity. JSON reports identify the schema with `format` and `version` fields.

```sh
cargo run -- inspect path/to/log.wal
cargo run -- crash /tmp/torn.wal 5
cargo run -- inspect /tmp/torn.wal
```

`crash` emits a fixed synthetic log with its final `N` bytes removed. It is intended for reproducible scanner experiments.
