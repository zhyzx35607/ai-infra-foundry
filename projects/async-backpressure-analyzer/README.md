# Rust Async Backpressure Analyzer

This crate statically scans Rust source for likely queue growth and detached async work. It recognizes common Tokio channel construction and sends, stream buffering calls, and spawned tasks, then reports source locations with confidence and flow evidence. It is a heuristic review aid: it does not type-check source or prove runtime rates.

Run `cargo run --manifest-path projects/async-backpressure-analyzer/Cargo.toml -- <path>` to scan a file or workspace. Use `--format json` for machine-readable findings; configurable queue limits and deterministic source suppressions are available through the CLI. The fixtures in `fixtures/` are standalone source snippets for risky unbounded sending and bounded, awaited consumption.

The analyzer uses a bounded parser input size and reports malformed Rust as a parse diagnostic rather than aborting a workspace scan. Findings should be reviewed alongside the cited producer-to-buffer-to-consumer evidence.
