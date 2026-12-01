# parquet-profiler

A read-only Rust CLI that inspects Parquet file and row-group metadata without reading column data. Directory traversal is deterministic, and configurable limits bound the number of files, row groups per file, and columns per file.

## Usage

```sh
cargo run --manifest-path projects/parquet-profiler/Cargo.toml -- ./dataset \
  --max-files 500 --max-row-groups 2000 --max-columns 300 \
  --predicate-column event_time --op ge --value 1700000000 --value-type integer
```

Predicate operators are `lt`, `le`, `eq`, `ge`, and `gt`. Value types are `integer`, `float`, `text`, and `boolean`. JSON output includes per-file and aggregate row counts and compressed byte sizes, row-group statistics and skew, predicate-pruning estimates, and diagnostics when statistics are missing or unusable. Unsupported or ambiguous statistics conservatively keep the row group as a possible match.
