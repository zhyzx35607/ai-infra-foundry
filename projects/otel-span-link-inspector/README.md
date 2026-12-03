# OpenTelemetry Span-Link Causality Inspector

This offline Rust CLI reads one OTLP-style span JSON object per JSONL record. It validates nonzero 32-hex trace IDs and nonzero 16-hex span IDs, bounds input size, and emits a deterministic graph report. A parent ID creates a parent edge within its trace; an explicit link creates a separate causal edge and never changes parentage. The report includes missing parents, dangling links, cross-trace links, duplicate spans, and cycles in the parent and link relations independently.

Run the tests and strict lint check without network access:

```sh
cargo test --offline --manifest-path projects/otel-span-link-inspector/Cargo.toml
cargo clippy --offline --manifest-path projects/otel-span-link-inspector/Cargo.toml --all-targets -- -D warnings
```

Read JSONL from stdin or use `--input FILE` (`-` means stdin). The default output is a text connectivity summary; `--json` writes nodes, typed edges, trace connectivity, and findings to stdout. `--output FILE` writes the JSON report to a file while preserving the text summary on stdout:

```sh
cargo run --offline --quiet --manifest-path projects/otel-span-link-inspector/Cargo.toml -- --json < projects/otel-span-link-inspector/fixtures/inspection.jsonl
cargo run --offline --quiet --manifest-path projects/otel-span-link-inspector/Cargo.toml -- --input projects/otel-span-link-inspector/fixtures/inspection.jsonl --output report.json
```

Each record has `traceId`, `spanId`, optional `parentSpanId`, and optional `links`. A link has `traceId`, `spanId`, and optional `attributes` in OTLP KeyValue-array or object form. IDs are case-insensitive hexadecimal and are normalized to lowercase. Empty or all-zero parent IDs mean there is no parent. Limits can be tuned with `--max-line-bytes`, `--max-records`, `--max-spans`, `--max-links` (total), `--max-links-per-span`, `--max-attributes`, `--max-attribute-bytes`, and `--max-total-attribute-bytes`; defaults are conservative for local inspection.

The checked-in fixture contains a normal two-span parent tree, a separate parent cycle, a two-edge span-link cycle, a resolved cross-trace link, and a dangling link. Replaying it with `--json` produces byte-identical output while keeping its three edge categories distinguishable by type.
