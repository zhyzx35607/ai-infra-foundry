# HTTP cache core

A transport-independent RFC-aware cache decision library. It evaluates a stored response using supplied timestamps and request headers; it does not perform network I/O.

The API includes bounded Cache-Control parsing, corrected age, freshness lifetime calculation, validator selection, Vary matching, shared-cache authorization safeguards, deterministic cache-key construction, and 304 metadata merging. Cache-Control input is bounded to 16 KiB and 128 directives. Entity tags are syntax-checked before being used as validators.

Run `cargo test --manifest-path Cargo.toml`, `cargo clippy --manifest-path Cargo.toml --all-targets -- -D warnings`, and `cargo run --quiet --manifest-path Cargo.toml < fixtures/cache-decisions.jsonl` from this directory. JSONL input uses `request`, `response`, `now`, and optional `shared` fields. Each output line reports disposition, reason, age, lifetime, validation requirement, validator, and diagnostics.
