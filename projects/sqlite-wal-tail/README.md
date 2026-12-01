# sqlite-wal-tail

`sqlite-wal-tail` is a read-only SQLite write-ahead-log (WAL) analyzer. It reads a WAL file directly and does not open, create, or modify its database. It validates the WAL header and frame sequence, reports checksum/salt/sequence failures and incomplete tails, reconstructs committed transactions, and summarizes checkpoint and retained-page state.

```text
cargo run --manifest-path projects/sqlite-wal-tail/Cargo.toml -- [OPTIONS] WAL_FILE
```

The default report is text. Use `--format json` for a machine-readable report. `--max-input-bytes N` (default 536870912) bounds the input size, and `--max-frames N` (default 10000000) bounds frame processing. Both limits accept non-negative integer values. A malformed header or read/limit error exits nonzero; damaged or incomplete frames are reported with their offsets and indices when enough of the WAL can be decoded.

This tool estimates checkpoint progress from WAL frame/page information; it does not inspect database contents and cannot establish whether a database has actually applied those frames.
