# OpenTelemetry Span-Link Causality Inspector

Offline Rust CLI that reads one OTLP-style span object per JSONL line, reconstructs trace-local parentage, and preserves explicit links as a separate edge relation. A link never supplies a parent. The report identifies missing parents, dangling links, cross-trace links, and cycles in both parent and link relations with stable evidence paths.

IDs are validated as non-zero hexadecimal 32-character trace IDs and 16-character span IDs. Ingestion is bounded to 1 MiB per line, 100,000 spans, and 500,000 links per span. Input order does not affect output ordering. Each link accepts an optional JSON object of attributes.

Run `cargo run --offline -- --input fixtures/causality.jsonl --json` for the full graph report. Use `--output FILE` to save JSON; without `--json`, stdout contains a compact connectivity summary. Input defaults to stdin. Run `cargo test --offline` and `cargo clippy --offline --all-targets -- -D warnings` from this directory.
