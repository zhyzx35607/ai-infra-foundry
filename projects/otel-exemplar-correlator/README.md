# OpenTelemetry Metric-Exemplar Trace Correlator

An offline Rust CLI correlates bounded JSONL metric points and exemplar references with JSONL span records. Each metric line has `metric` and `points`; each point has `timestamp_unix_nano` and optional `exemplars`; each exemplar has 32-hex-character `trace_id`, 16-hex-character `span_id`, `timestamp_unix_nano`, and optional `sampled`. Each trace line has `trace_id`, `span_id`, `start_time_unix_nano`, `end_time_unix_nano`, and optional `sampled`.

```sh
cargo run --offline --manifest-path projects/otel-exemplar-correlator/Cargo.toml -- \
  --metrics projects/otel-exemplar-correlator/fixtures/metrics.jsonl \
  --traces projects/otel-exemplar-correlator/fixtures/traces.jsonl \
  --tolerance-nanos 2
```

The single JSON output contains stable-sorted diagnostics and aggregate classification counts. A valid exemplar time is within the span interval expanded by the given tolerance. Exact trace/span ID duplicates are classified as `duplicate_span`; a span ID found only under another trace is `trace_id_mismatch`. Input errors produce a JSON object with an explicit error message and an empty report. Inputs are processed as independent streams with limits for line bytes, total bytes per stream, record count, and total exemplar count. Defaults are 1 MiB per line, 64 MiB per stream, and 100,000 records/exemplars; override using `--max-line-bytes`, `--max-total-bytes`, `--max-records`, or `--max-exemplars`.

Run tests and strict Clippy offline:

```sh
cargo test --manifest-path projects/otel-exemplar-correlator/Cargo.toml --offline
cargo clippy --manifest-path projects/otel-exemplar-correlator/Cargo.toml --all-targets --offline -- -D warnings
```
