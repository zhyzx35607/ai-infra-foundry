# Segmented WAL Timeline Inspector

Read-only streaming analysis of segmented WAL files. The tool sorts observed sequence numbers into a deterministic timeline, reports gaps and duplicates, flags segment order inconsistencies and torn final records, and emits JSON evidence without changing source files.

## Segment format

All integers are little-endian. Each segment begins with a 16-byte header: ASCII `WAL1`, an unsigned 64-bit segment ordinal, and CRC-32/IEEE of the first 12 bytes. Each record has a 16-byte header containing unsigned 64-bit sequence, unsigned 32-bit payload length, and CRC-32/IEEE; its checksum covers the first 12 header bytes followed by the payload. Payloads are opaque. Records are bounded to 16 MiB. A partial record header or payload at EOF is reported as an incomplete tail. An invalid record checksum is reported and excluded from the recovery boundary.

## Use

`wal-timeline-inspector --directory segments/` reads regular files in lexical filename order. A JSON manifest is an array of `{ "path": "segment-0001.wal", "ordinal": 1 }`; JSONL accepts one such object per line. Relative manifest paths resolve against the manifest directory. Use `--max-bytes`, `--max-records`, and `--max-segments` to bound work. The output is a stable JSON audit report.

Run `cargo test --manifest-path Cargo.toml` and `cargo clippy --manifest-path Cargo.toml --all-targets -- -D warnings` from this directory.
