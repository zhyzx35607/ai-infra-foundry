# WAL Recovery Engine

This crate provides a version 1 append-only write-ahead log, bounded recovery scanning, committed key-value replay, and a repair CLI. It is a local storage primitive and does not model replication.

## Record format

Each record has a 24-byte little-endian header followed by its payload.

| Offset | Width | Meaning |
| --- | ---: | --- |
| 0 | 4 | ASCII magic `WALR` |
| 4 | 1 | Format version, currently `1` |
| 5 | 1 | Record kind, `1` operation or `2` commit |
| 6 | 2 | Reserved, zero |
| 8 | 8 | Monotonic sequence number, starting at `1` |
| 16 | 4 | Payload length |
| 20 | 4 | IEEE CRC-32 over header bytes 4 through 19 and payload |
| 24 | variable | Payload |

Operation payloads start with an opcode byte (`1` put, `2` delete), followed by little-endian `u32` key and value lengths and the corresponding bytes. Deletes require a zero value length. A commit marker has an empty payload. Recovery publishes operations only when it validates the commit marker, so an incomplete transaction never changes replay state. Sequence numbers continue across transaction boundaries.

`recover` accepts any `Read` implementation and applies byte, record, and payload limits. Its report gives the last committed byte boundary, total bytes scanned, record and transaction counts, replayed state as byte-array key/value entries, and the exact reason scanning stopped. The boundary is suitable for truncation because it never advances past a verified commit.

## CLI

```text
wal-recovery [--repair] [--max-bytes N] [--max-records N] [--max-payload-bytes N] LOG
```

The CLI prints a JSON recovery report. `--repair` truncates a log with a tail to `valid_prefix_bytes` and syncs the file. Without that flag inspection is read-only.

## Rust API

Use `encode_transaction(first_sequence, operations)` to build transactions and `recover(reader, limits)` to scan them. `Operation` supports `Put(Vec<u8>, Vec<u8>)` and `Delete(Vec<u8>)`. `encode_record` is available for low-level format fixtures and tooling.
