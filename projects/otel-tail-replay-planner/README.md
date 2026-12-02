# OpenTelemetry tail replay planner

Replays deterministic JSONL spans through error, maximum-span-latency, and attribute-match rules while enforcing a byte-bounded active-trace buffer. Input records use `trace_id`, `span_id`, `at_ns`, `duration_ns`, optional `error`, `attributes`, `links`, `exemplars`, and `bytes`.

```sh
cargo run --offline --manifest-path projects/otel-tail-replay-planner/Cargo.toml -- --input projects/otel-tail-replay-planner/fixtures/workload.jsonl --capacity-bytes 4096 --window-ns 100000000 --latency-ns 500000000
```

Output is a stable JSON report. The CLI also accepts stdin and `--attribute key=value`. Buffer capacity and decision window can be varied across runs for policy comparisons.
