# OpenTelemetry Baggage Auditor

An offline JSONL auditor for baggage propagation across recorded service boundaries. Each event has an `event_id`, `service`, optional `parent_event_id`, and a `baggage` array of `{ "key", "value", "source"? }` entries. Values are never included in findings.

```sh
cargo run --offline --manifest-path projects/otel-baggage-auditor/Cargo.toml -- events.jsonl --policy policy.json
```

The parser enforces a per-record byte limit and event-count limit before analysis. Output is deterministic JSON with per-edge dropped, mutated, introduced, and policy findings plus aggregate counts. Policy JSON fields and defaults are defined by `Policy` in `src/policy.rs`.
