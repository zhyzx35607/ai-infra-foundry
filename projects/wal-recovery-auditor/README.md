# WAL Recovery Auditor

`wal-recovery-auditor` checks bounded append-only logs containing records of
`length | sequence | payload | checksum`. Length and sequence fields are
configurable unsigned integers (1–8 bytes); the checksum covers the encoded
length, sequence, and payload. Supported checksums are CRC-32/ISO-HDLC and
FNV-1a 32-bit. Defaults are 4-byte length, 8-byte sequence, big-endian fields,
CRC-32, and a 1 MiB maximum payload.

The parser streams records and enforces file, record-count, and payload-size
limits before allocating payload memory. It returns a verified-prefix summary
and a non-mutating repair plan. Only an incomplete final header or payload is
eligible for an explicit truncation offset. Checksum faults, sequence gaps,
and oversized records stop parsing and require an operator decision; the tool
never edits the input file.

```text
cargo run --manifest-path projects/wal-recovery-auditor/Cargo.toml -- \
  --json --length-bytes 4 --sequence-bytes 8 --checksum crc32 log.wal

cargo run --manifest-path projects/wal-recovery-auditor/Cargo.toml \
  --bin wal-fixture-gen -- /tmp/wal-fixtures 3
```

The fixture generator writes a clean log, a fixture at every byte truncation
point, a sequence gap, and an interior checksum corruption, plus a JSON
manifest. An empty file is treated as a clean zero-record log; sequence
continuity is checked after the first valid record.
