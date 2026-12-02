# OTLP metric cardinality budget analyzer

This standalone Rust CLI reads one OTLP JSON `ExportMetricsServiceRequest` from a file or stdin. It validates resource, scope, metric, data-point and attribute structure, then estimates distinct metric series using the metric name, scope name, selected resource attributes and selected data-point attributes. Exemplar values and numeric measurement values are not part of series identity.

```sh
cargo run --offline --manifest-path projects/otel-cardinality-budget/Cargo.toml -- \
  --budget 4 --top 10 projects/otel-cardinality-budget/fixtures/high-cardinality.json
```

The JSON report includes budget status, total unique series, top attribute contributors, projected unique series after removing each attribute, and a projected series count after bucketing the attribute's values. `--max-bytes` bounds input reads (default 16 MiB); oversized and malformed inputs produce a stable JSON error and exit status 2. Attribute selectors accept comma-separated exact keys; `--include-resource` and `--include-datapoint` restrict their respective attribute sets, while corresponding `--exclude-*` flags remove keys.

Run checks with:

```sh
cargo test --offline --manifest-path projects/otel-cardinality-budget/Cargo.toml
cargo clippy --offline --manifest-path projects/otel-cardinality-budget/Cargo.toml --all-targets -- -D warnings
```
