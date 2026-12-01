# Parquet Page Auditor

A read-only, bounded Parquet footer auditor. It reads the four-byte header and eight-byte tail, then parses at most 16 MiB of Thrift Compact Protocol footer metadata. It never reads column payloads. Multiple file paths are emitted as one JSON object per line; an error for one path does not prevent later paths from being processed.

```sh
cargo run --manifest-path projects/parquet-page-auditor/Cargo.toml -- file.parquet other.parquet
```

Diagnostics contain stable codes, severity, and half-open byte ranges. The parser checks file magic, footer bounds, metadata structure, column chunk bounds, page-index offsets, and overlapping chunks. Footer corruption is represented as a diagnostic rather than a panic.
