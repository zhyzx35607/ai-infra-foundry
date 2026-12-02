# Rust Async Backpressure and Queue-Bound Analyzer

This source scanner reports queue construction and send/task-flow patterns from Rust files. Findings include source paths, line and column, certainty, and the evidence used. Syntax and flow it cannot resolve are returned as diagnostics rather than silently treated as safe.

Run it against one file or a directory:

```sh
cargo run --manifest-path projects/rust-async-backpressure-analyzer/Cargo.toml -- path/to/source
cargo run --manifest-path projects/rust-async-backpressure-analyzer/Cargo.toml -- --max-files 500 src/
```

The command prints one JSON report with `files_scanned`, `findings`, and `diagnostics`. Direct `tokio::sync::mpsc`, `broadcast`, `oneshot`, `flume`, and `async_channel` constructors are recognized when bound to a two-element tuple. Basic sender and receiver names are associated with send and receive method calls; send sites, simple clones, and sends inside loop bodies are included in evidence. Unbounded constructors are reported as proven unbounded.

This is a syntactic intraprocedural analyzer, not a Rust type checker. Queue capacity propagation, dynamic dispatch, complex destructuring, interprocedural transfers, and task completion/join relationships are not modeled. Macros, loop bodies, and spawned tasks produce diagnostics to make those analysis limits visible. Send-result findings use syntactic evidence and should be reviewed in context. A clean report is not proof that a program is bounded.
