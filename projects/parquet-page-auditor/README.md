# Parquet Page Auditor

A read-only, bounded Parquet footer auditor. It reads the four-byte header and eight-byte tail, then parses a configurable amount of Thrift Compact Protocol footer metadata. It never reads column payloads. Reports inventory row groups and column chunks with page offsets, encodings, compression, and declared sizes, and diagnose invalid ranges and size inconsistencies. Multiple file paths are emitted as one JSON object per line; an error for one path does not prevent later paths from being processed.

```sh
cargo run --manifest-path projects/parquet-page-auditor/Cargo.toml -- --max-metadata-bytes 8388608 file.parquet other.parquet
```

Diagnostics contain stable codes, severity, and half-open byte ranges. The parser checks file magic, footer bounds, metadata structure, column chunk bounds, page-index offsets, and overlapping chunks. Footer corruption is represented as a diagnostic rather than a panic.
