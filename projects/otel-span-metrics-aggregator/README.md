# OTLP Span Metrics Aggregator

This crate turns normalized span records and OTLP JSON exports into event-time RED metrics. It supports JSONL input, bounded-lateness tumbling or sliding windows, deterministic cardinality overflow, latency histograms, exemplars, and service dependency edges.

Run the standalone CLI with `cargo run --manifest-path projects/otel-span-metrics-aggregator/Cargo.toml -- jsonl input.jsonl`. Use `-` as the input path to read standard input. The `json` mode accepts a single OTLP JSON export. Both modes emit one deterministic JSON report.

Window durations are configured in milliseconds. `--window-size-ms` sets the window length, `--window-slide-ms` optionally sets the slide (defaulting to the window length), `--allowed-lateness-ms` sets the bounded lateness, and `--late-policy` selects `drop` or `update` for late spans that still belong to pending windows. `--max-series` limits each window's retained metric series. Unknown routes and cardinality overflow use stable dimensions to keep labels bounded.

Span timestamps accept OTLP decimal nanoseconds and RFC 3339 timestamps. Windows use span end time as event time, and latency is the difference between end and start time. HTTP route labels prefer `http.route` or `url.template`, falling back to the span name.
