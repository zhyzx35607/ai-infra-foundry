# Vector clock analyzer

The library represents a clock as a sparse map from node identifiers to positive counters. Zero components are omitted, keys serialize in sorted order, node identifiers must be nonempty and contain no control characters, and deserialized clocks are limited to 256 nodes. `increment` and `merge` accept a caller-selected node limit and report overflow or limit violations.

`relation` returns `before`, `after`, `equal`, or `concurrent` using component-wise partial order. `analyze` reports causal predecessors for each event and a stable conflict group for each concurrent event pair. Pairwise groups ensure every reported group contains only mutually concurrent events.

The CLI reads JSONL events from standard input. Each line has a unique `id`, a `node`, and a sparse `clock` object.

```json
{"id":"write-a","node":"node-a","clock":{"node-a":1}}
{"id":"write-b","node":"node-b","clock":{"node-b":1}}
```

It emits one canonical JSON line containing the full analysis. Limits default to 100,000 events, 256 nodes, and 64 MiB of input. Configure them with `--max-events`, `--max-nodes`, and `--max-bytes`.

```sh
cargo run --manifest-path projects/vector-clock-analyzer/Cargo.toml -- --max-events 5000 < trace.jsonl
```
