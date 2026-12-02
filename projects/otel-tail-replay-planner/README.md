# OpenTelemetry tail replay planner

Replays deterministic JSONL spans through composable error, maximum-span-latency, and attribute-match rules while enforcing a byte-bounded active-trace buffer. Rules match with OR semantics by default, or all must match when `--require-all` is set. Input records use `trace_id`, `span_id`, `at_ns`, `duration_ns`, optional `error`, `attributes`, `links`, `exemplars`, and `bytes`.

```sh
cargo run --offline --manifest-path projects/otel-tail-replay-planner/Cargo.toml -- --input projects/otel-tail-replay-planner/fixtures/workload.jsonl --capacity-bytes 4096 --window-ns 100000000 --latency-ns 500000000
```

Output is a stable JSON report with sampled latency, processed memory, yield, completeness, decision reasons, and finalization causes. The CLI also accepts stdin and `--attribute key=value`. Deterministic sweeps accept comma-separated values with `--sweep-capacities`, `--sweep-windows-ns`, and `--sweep-latencies-ns`. For example, `--sweep-capacities 1024,4096 --sweep-windows-ns 100000000,5000000000 --sweep-latencies-ns 250000000,500000000` emits a machine-readable report for each combination.
