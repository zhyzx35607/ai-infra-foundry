# Delta Snapshot Resolver

Resolve a Delta Lake snapshot at a given version from `_delta_log` commit JSON and JSON checkpoints. The tool reads transaction-log metadata only and does not access Parquet or other table data files.

```text
cargo run -- <table-path> <version>
cargo run -- <table-path> <version> --manifest
```

The default per-line JSON limit is 8 MiB. The library exposes `read_jsonl` for callers that need a different bound, plus `resolve(table_path, version, max_line_bytes)`. Active files are emitted in bytewise path order. Removal actions delete active entries, while checkpoint state is used as the base followed by every commit through the requested version. Missing intervening commit versions and unsupported protocol features fail with diagnostics.

Protocol versions through reader version 3 and writer version 7 are accepted. The resolver rejects unknown declared reader or writer features because it cannot validate their snapshot semantics. The action model includes core protocol, metadata, add, remove, and transaction records, along with commit info, domain metadata, and CDC records.
