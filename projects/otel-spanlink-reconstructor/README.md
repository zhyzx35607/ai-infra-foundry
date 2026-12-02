# OTLP span-link critical-path reconstructor

This crate ingests bounded OTLP JSON trace documents and reconstructs deterministic dependency paths from parent relationships and span links. It reports duration-based self time, inter-span dependency wait, path criticality, edge explanations, and validation diagnostics. Missing targets are diagnosed as incomplete trace edges. Cycles are diagnosed and excluded from the DAG used for path calculation. Overlap greater than the configured skew tolerance is reported while its dependency edge remains represented with zero wait.

The input follows OTLP JSON `resourceSpans[].scopeSpans[].spans[]` and must contain one trace per invocation. Span identifiers must be 16 hexadecimal digits, and trace identifiers must be 32 hexadecimal digits. `startTimeUnixNano` and `endTimeUnixNano` accept OTLP decimal strings or JSON integers. Input size, span count, and dependency-edge count have explicit defaults in `Config`.

```sh
cargo run --offline --manifest-path projects/otel-spanlink-reconstructor/Cargo.toml -- reconstruct projects/otel-spanlink-reconstructor/traces/async-linked.json
cargo run --offline --manifest-path projects/otel-spanlink-reconstructor/Cargo.toml -- generate 100 > /tmp/trace.json
cargo run --release --offline --manifest-path projects/otel-spanlink-reconstructor/Cargo.toml -- benchmark --sizes 100,1000,10000
```

The benchmark emits input bytes, elapsed time, throughput, and an estimated peak working-set size based on the input buffer, span/graph arrays, and attribution storage. Output JSON sorts spans, edges, and diagnostics for repeatability.

Run the behavioral checks with `cargo test --offline --manifest-path projects/otel-spanlink-reconstructor/Cargo.toml`. They cover bounded ingestion, parent and link paths, cycle rejection, clock skew, missing spans, and deterministic output.
