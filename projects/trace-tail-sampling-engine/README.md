# Deterministic Trace Tail-Sampling Engine

This standalone Rust crate compares complete-trace retention policies against JSONL span input. It supports error, latency, attribute-equality, and seeded probabilistic rules, composed with `any` and `all`. Reports include stable per-trace explanations, retained trace counts, and estimated retained volume. Span attributes and grouped output use ordered maps so fixed-seed runs serialize identically.

Each JSONL record is a span with `trace_id`, `span_id`, and `timestamp_ms`. Optional fields are `duration_ms`, `status` (`unset`, `ok`, or `error`), `attributes`, `sampled_end`, and `estimated_bytes`. A trace is complete when any span has `sampled_end: true`. Invalid records are skipped with line-numbered diagnostics on stderr. The default record cap is 1 MiB and can be changed with `--max-line-bytes`.

The `TraceBuffer` API models bounded streaming ingestion with trace-count and byte limits. On capacity pressure it evicts the oldest trace, and `flush_incomplete` resolves remaining unfinished traces according to the explicit incomplete behavior.

```sh
cargo run --offline --manifest-path projects/trace-tail-sampling-engine/Cargo.toml -- \
  projects/trace-tail-sampling-engine/fixtures/spans.jsonl \
  projects/trace-tail-sampling-engine/fixtures/policy.json
cargo test --offline --manifest-path projects/trace-tail-sampling-engine/Cargo.toml
cargo clippy --offline --manifest-path projects/trace-tail-sampling-engine/Cargo.toml --all-targets -- -D warnings
```
