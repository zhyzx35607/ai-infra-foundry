# JSONPath Engine

A bounded JSONPath subset evaluator for JSON values. Expressions start at `$` and support `.property`, `['property']` or `["property"]`, non-negative `[index]`, `[*]` and `.*`, plus direct-property array filters of the form `[?(@.property OP JSON-scalar)]`. Filter operators are `==`, `!=`, `<`, `<=`, `>`, `>=`. Relational comparisons apply to numbers and strings. Equality applies to any JSON value. Recursive descent, slices, scripts, escaped quoted keys, and compound predicates are rejected with a diagnostic code, byte offset, and message.

`Query::compile` enforces expression-byte and path-depth limits before evaluation. `Query::evaluate` bounds visited values and result count, returns array matches in input order, and sorts object wildcard matches by key. The CLI prints one matched JSON value per line. Pass `-` as the file to read a single JSON document from stdin, or use `--jsonl` to process each non-empty line of a JSONL file or stdin. `--project id,name` projects those top-level fields from each matched object, omitting fields that are absent. For example, `jsonpath '$.items[*]' document.json --project id,name`.

Run `cargo test --locked` and `cargo clippy --locked -- -D warnings` in this directory.
