# Prompt Token Budget Allocator

Offline Rust library and JSON CLI for deterministic prompt-section allocation. Implement `TokenEstimator` to connect an exact tokenizer. The default estimator is a conservative whitespace/character estimate.

Run with `cargo run --manifest-path Cargo.toml --offline --bin prompt-budget < fixtures/feasible.json`. Requests contain a hard `budget`, a `policy` (`priority_first` or `proportional`), and typed `sections`. Each section has an `id`, `kind`, tagged `content` (`text` or `passages`), optional `priority`, `required`, and `max_tokens`.

Required sections are allocated before optional sections and produce a diagnostic error when their capped estimates exceed the budget. Reports preserve input order and explain fully omitted or truncated content.
