# Incremental SQL Lexer

A dialect-configurable SQL lexer that retains byte-based source spans for tokens and diagnostics. The library supports streaming input, incomplete lexical constructs, and localized edits that reuse tokens outside the affected region.

## Library

Configure quote delimiters, identifier rules, comment forms, operators, and keyword handling with a dialect value. Feed source chunks to the lexer to retrieve completed tokens while retaining incomplete input for the next chunk. Tokens expose their kind, exact source text, and half-open byte span.

An editable document accepts a UTF-8 byte replacement range and inserted text. It lexes from the affected token until it reaches a matching unchanged suffix, then adjusts the spans of reused tokens. `lex` accepts complete input and represents unfinished quoted forms and block comments as incomplete tokens with diagnostics.

## Command line

The `sql-lex` executable reads a JSON request from standard input and writes tokens and diagnostics as JSON. Supply `sql` for a full lex, or `sql` and an `edits` array of byte-range replacements for incremental mode. Each edit has `start`, `end`, and `replacement` fields.

```sh
printf '%s\n' '{"sql":"SELECT * FROM t"}' | cargo run --manifest-path projects/incremental-sql-lexer/Cargo.toml --bin sql-lex
```

## Verification

```sh
cd projects/incremental-sql-lexer
cargo test --locked
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
```
