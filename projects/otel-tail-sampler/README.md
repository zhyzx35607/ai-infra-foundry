# OpenTelemetry tail sampler

This project contains a bounded trace-level sampling engine and a JSONL replay
CLI in Rust, alongside the existing Go OTLP/HTTP sampler. The Rust engine buffers
spans by trace ID, then makes one deterministic decision for the assembled trace.
Error, trace-duration, attribute, and seeded probabilistic policies are
evaluated in that precedence order. Trace duration is the greatest observed
span end minus the earliest observed span start. Every decision includes the
result and explanation for each policy.

The replay CLI accepts one span JSON object per line. Timestamps are integer
milliseconds: `start_ms` and `end_ms` describe the span interval, and
`event_time_ms` describes when the sampler received it. Trace IDs are 32 hex
characters; span and parent span IDs are 16 hex characters. `status: 2` denotes
an OpenTelemetry error. Example:

```json
{"trace_id":"00000000000000000000000000000001","span_id":"0000000000000001","start_ms":10,"end_ms":15,"event_time_ms":20,"status":2,"attributes":{"service":"checkout"}}
```

Run a replay from a file or standard input:

```sh
cargo run --offline --manifest-path projects/otel-tail-sampler/Cargo.toml -- \
  --input projects/otel-tail-sampler/fixtures/error.jsonl \
  --max-traces 10000 --max-buffered-bytes 67108864 \
  --max-spans-per-trace 1000 --idle-timeout-ms 5000 \
  --latency-threshold-ms 500 --attribute service=checkout \
  --sample-rate 0.05 --seed 335
```

Each decision is emitted as JSONL with a trace-level reason and per-policy
explanations. A final summary reports retained and dropped traces, received
spans, memory-pressure evictions, and any remaining buffer usage. When a trace
is idle for the configured timeout, the sampler evaluates the spans it has
received so far and marks the decision as incomplete. At end of input, buffered
traces are evaluated as an explicit shutdown flush.

The engine bounds the number of buffered traces, total accounted span bytes,
spans per trace, and idle lifetime. Capacity pressure deterministically evicts
the oldest buffered trace, breaking timestamp ties by trace ID. A single trace
that exceeds its span or byte bound is dropped as a whole. Trace decisions and
fallback sampling are stable for a given seed and trace ID.

Verify the Rust crate and strict lints with:

```sh
cargo test --manifest-path projects/otel-tail-sampler/Cargo.toml --offline
cargo clippy --manifest-path projects/otel-tail-sampler/Cargo.toml --offline --all-targets -- -D warnings
```

The Go OTLP/HTTP proxy remains available through `go test ./...` and
`go run ./cmd/otel-tail-sampler`; see its flags in that command's `--help` output.
