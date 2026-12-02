# Rust Unsafe Auditor

A bounded lexical and structural inventory of Rust unsafe blocks, unsafe functions, and unsafe trait implementations. Findings are review cues and do not prove or disprove memory safety. The scanner does not expand macros and reports macro definitions as unsupported. Syntax errors and unreadable or oversized files are explicit diagnostics.

## Run

```sh
cargo test --manifest-path projects/rust-unsafe-auditor/Cargo.toml --offline
cargo clippy --manifest-path projects/rust-unsafe-auditor/Cargo.toml --offline --all-targets -- -D warnings
cargo run --manifest-path projects/rust-unsafe-auditor/Cargo.toml --offline -- --format json path/to/rust/tree
```

Use `--format text` for text output. Policy switches are `--no-undocumented`, `--no-public-unsafe`, and `--no-exposed-blocks`. A directory scan visits `.rs` files recursively. The limits are 2,000 files and 1 MiB per file. JSON includes stable findings and diagnostics, source spans, confidence, nearby safety comments, enclosing API, visibility, and a conservative public reachability indicator. Module-level safety and macro expansion are not inferred.
