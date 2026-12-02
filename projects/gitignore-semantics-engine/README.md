# Git Ignore Semantics Engine

A dependency-free Rust evaluator for ordered `.gitignore`-style rules with source/line provenance. Append a repository rule file first, then nested files in directory traversal order; nested file bases are repository-relative. The final matching rule determines the result. The CLI accepts `--rules FILE`, repeated `--rule-file BASE=FILE`, `--json`, and paths (or one path per stdin line).

Supported forms: blank/comment lines, escaped leading `#` and `!`, negation, leading `/` anchoring, trailing `/` directory-only rules, `*`, `?`, `**`, and bracket classes including `[!...]`. Backslash escapes the next character. Character ranges and Git's ignored-parent traversal restriction are not modeled. Triple-star runs, trailing escapes, and malformed classes produce diagnostics. Paths use `/` and are repository-relative.

The fixture suite uses `name|rule-stack|path|kind|decision|final-pattern` records; rule-stack entries are `source@base:pattern;pattern` and preserve file order. Run `cargo test --manifest-path projects/gitignore-semantics-engine/Cargo.toml --offline`, the corresponding `cargo clippy --all-targets --offline -- -D warnings`, and `cargo run --manifest-path projects/gitignore-semantics-engine/Cargo.toml --offline -- fixtures`.
