# Budgeted adaptive trace sampling planner

Reads one span per JSONL line from stdin. Each span has `trace_id`, `service`, `operation`, `duration_ms`, optional `error` and optional estimated encoded `bytes`. Emits one JSON report with deterministic trace decisions, reason codes, volume totals and retained signal coverage.

```sh
cargo run --manifest-path projects/trace-sampling-planner/Cargo.toml -- --budget-bytes 100000 --latency-ms 750 < spans.jsonl
```

The aggregator bounds live trace count, aggregate estimated bytes, spans per trace and total input lines. It retains only bounded summaries, not span payloads. Candidates are scored by composable error, latency, rarity and service-coverage signals, then ordered by score and trace ID. A greedy pass includes any candidate that fits the remaining byte budget. Byte estimates are supplied by the input producer.
