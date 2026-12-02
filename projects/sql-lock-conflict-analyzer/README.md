# SQL Transaction Lock-Conflict Analyzer

Offline JSONL analyzer for declared transaction lock traces. It builds a wait-for graph, reports deterministic deadlock-cycle witnesses, and identifies opposite resource acquisition orders with transaction provenance.

```sh
cargo run --manifest-path projects/sql-lock-conflict-analyzer/Cargo.toml -- projects/sql-lock-conflict-analyzer/fixtures/deadlock.jsonl
cargo run --manifest-path projects/sql-lock-conflict-analyzer/Cargo.toml -- --max-bytes 200000 --max-events 5000 - < trace.jsonl
```

Each non-empty JSONL line is one event. Supported event records are `{"type":"acquire","transaction":"t1","resource":"table:row","mode":"shared|exclusive|update"}`, `release` with transaction and resource, and `wait` with transaction/resource/mode. An explicit `{"type":"unsupported","construct":"...","detail":"..."}` event preserves a coverage diagnostic. Malformed or unknown records fail parsing rather than being silently ignored.

Resources and transaction IDs are opaque, case-sensitive strings. Shared locks are compatible with shared locks; exclusive and update modes conflict with every mode. Wait events consult earlier acquisitions that have not been released. The report describes declared events only. It does not parse SQL or infer implicit locks, lock escalation, predicate/range locks, isolation-level behavior, or vendor-specific semantics. Such behavior must be represented by the caller or reported as unsupported.

The default input limit is 1 MiB and 20,000 events. IDs and unsupported detail strings are limited to 256 bytes. Both input limits can be configured on the CLI; limits reject the trace rather than truncating it.
