# OpenTelemetry tail-sampling engine

This standalone Rust crate assembles spans by trace ID and evaluates a trace when it receives a span marked `sampled_end`. Incomplete traces are evaluated for explanation and dropped when evicted or when input ends. The OTLP JSON parser accepts `resourceSpans` export requests, direct OTLP span objects, and normalized span JSON records. A `sampledEnd` boolean provides an explicit completion signal for JSONL replay because OTLP spans do not carry a trace-completion marker.

Policy JSON uses named `error`, `latency`, `attribute`, `probabilistic`, `any`, and `all` rules. Probabilistic decisions hash the trace ID and seed, so replay produces stable outcomes.

Replay a JSONL file with a policy file. The optional memory budget overrides the configured `max_buffer_bytes`.

```sh
cargo run --offline -- --memory-budget 1048576 fixtures/seeded.jsonl fixtures/policy.json
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings
```

The JSON output includes per-trace explanations and aggregate retained/dropped, incomplete, eviction, policy-match, and peak-buffer counters.
