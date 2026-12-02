# Inference trace SLO attributor

Offline Rust analyzer that reconstructs per-request latency from versioned JSONL span boundary events and reports phase contributions, deadline misses, quantiles, and diagnostics. Input is bounded by line bytes, request count, events per request, and total lines.

Schema version 1 has `schema_version`, `trace_id`, `request_id`, `span_id`, `phase`, `event`, and `timestamp_ns`. Phases are `lifecycle`, `queueing`, `prefill`, `decode`, and `transport`; event is `start` or `end`. A request lifecycle is the earliest timestamped event through the latest timestamped event. Span intervals with invalid clock order are excluded; intervals within a phase are unioned so overlapping spans do not inflate that phase's contribution. Diagnostics identify malformed/unsupported events, missing boundaries, overlaps, gaps, and clock anomalies.

```sh
cargo run --manifest-path projects/inference-slo-attributor/Cargo.toml -- --objective-ns 800000000 < events.jsonl
cargo test --manifest-path projects/inference-slo-attributor/Cargo.toml
cargo clippy --manifest-path projects/inference-slo-attributor/Cargo.toml --all-targets -- -D warnings
```

The report is a single deterministic JSON object, with requests sorted by `(trace_id, request_id)`. Quantiles use nearest-rank selection over complete request latencies. A deadline miss means latency is strictly greater than the configured objective.
