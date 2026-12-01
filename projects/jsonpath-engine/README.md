# JSONPath Engine

A small bounded JSONPath subset evaluator for JSON values. Expressions start at `$` and support `.property`, `['property']`, `[index]`, `[*]`/`.*`, and array filters of the form `[?(@.property OP JSON-scalar)]` where `OP` is `==`, `!=`, `<`, `<=`, `>`, or `>=`. Recursive descent, slices, scripts, and compound predicates are rejected with structured diagnostics.

`Query::compile` accepts limits for expression bytes, query depth, traversal work, and result count. `Query::evaluate` returns matches in input array order; object wildcard matches are sorted by key. The CLI prints one matched JSON value per line: `jsonpath '$.items[*].name' document.json`; pass `-` for stdin or `--jsonl` to process a JSONL file.

Run `cargo test --locked` and `cargo clippy --locked -- -D warnings` in this directory.
