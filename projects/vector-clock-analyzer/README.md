# Vector clock analyzer

The library represents a clock as a sparse map from node identifiers to positive counters. Zero components are omitted, keys serialize in sorted order, node identifiers must be nonempty and contain no control characters, and deserialized clocks are limited to 256 nodes. `increment` and `merge` accept a caller-selected node limit and report overflow or limit violations.

`relation` returns `before`, `after`, `equal`, or `concurrent` using component-wise partial order. `analyze` reports causal predecessors, concurrent events, and a deterministic pair summary with each relation, merged clock, and conflict flag. Conflict groups are emitted for concurrent writes or deletes to the same resource. Node identifiers are limited to 256 UTF-8 bytes, and vector clocks default to 256 participants.

The CLI reads JSONL events from standard input. Each line has a unique `id`, a `node`, and a sparse `clock` object.

```json
{"id":"write-a","node":"node-a","clock":{"node-a":1}}
{"id":"write-b","node":"node-b","clock":{"node-b":1}}
```

It emits one canonical JSON line containing the full analysis and line-numbered diagnostics. It rejects malformed records, duplicate IDs, oversized clocks, and records whose declared node has no positive clock component. Limits default to 2,000 events, 256 participants, 1 MiB per record, and 64 MiB total input. Configure them with `--max-events`, `--max-nodes`, `--max-record-bytes`, and `--max-bytes`. Pair summaries are quadratic in event count, so `--max-events` is capped at 2,000.

```sh
cargo run --manifest-path projects/vector-clock-analyzer/Cargo.toml -- --max-events 5000 < trace.jsonl
```
