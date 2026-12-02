# Bounded Streaming JSONPath Query Engine

This Rust crate evaluates a deliberately small JSONPath subset: `$` root, `.name` object keys, `[N]` non-negative array indices, `.*` and `[*]` wildcards, and `[?(@.name OP scalar)]` array filters. Filter operators are `==`, `!=`, `<`, `<=`, `>`, and `>=`; operands are JSON strings, numbers, booleans, or null. Recursive descent, unions, slices, quoted bracket keys, regex, and compound predicates are rejected with indexed source spans.

The evaluator consumes a `Read` through a byte-limited streaming JSON deserializer, skips unrelated branches, bounds nesting depth and query size/steps, and stops as soon as the result budget is exceeded. It retains only selected result subtrees (and one bounded object at a time for a filter). Successful results preserve document traversal order. Outcomes have stable `ok` or `error` status records and machine-readable error codes. Query failures include byte spans, and JSON parser failures include line and column when serde reports them.

The CLI reads JSON Lines records of the form `{"query":"$.items[*]","json":"{\"items\":[1,2]}"}`. The document is JSON text encoded as a string so it can be streamed after reading the request line. An optional `limits` object accepts `max_input_bytes`, `max_depth`, `max_results`, `max_query_bytes`, and `max_query_steps`. It writes one deterministic JSON outcome per input line, continuing after malformed requests.

Run `cargo test --locked` and `cargo clippy --all-targets -- -D warnings` in this directory.
