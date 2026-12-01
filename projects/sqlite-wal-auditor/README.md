# SQLite WAL auditor

A read-only, bounded parser for SQLite WAL files. It validates the WAL header, frame salts and rolling checksums, reports commit boundaries, torn tails and page versions, and never opens or modifies the database file.

```sh
cargo run --manifest-path projects/sqlite-wal-auditor/Cargo.toml -- --json path/to/database-wal
```

Limits are configurable with `--max-bytes`, `--max-frames`, and `--max-diagnostics`; page size can be capped with `--max-page-size`. JSON output is deterministic and integrity diagnostics produce a nonzero exit code. WAL format checksums use the byte order selected by the magic value; stored numeric header and frame fields are big-endian.
