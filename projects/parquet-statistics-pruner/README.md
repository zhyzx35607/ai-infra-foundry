# Parquet Statistics Pruner

A standalone conservative row-group pruning library and CLI. Input is JSON with a predicate and row groups; each column statistic has a type, optional min/max, optional null count, and row count. The CLI accepts a fixture path or JSON on stdin and reports each retained or pruned group with a reason.

Predicates use tagged JSON objects: comparisons (`eq`, `ne`, `lt`, `le`, `gt`, `ge`) have `column` and typed `value`; `and`/`or` have `predicates`; `is_null`/`is_not_null` have `column`. Scalars use `{ "type": "i64|u64|f64|bool|string", "value": ... }`. Column types use `{ "type": "i64|u64|f64|bool|string" }`, or `{ "type":"unsupported", "name":"..." }`.

Bounds flagged as truncated, absent, malformed, unsupported, or incompatible are inconclusive and retain the row group. Null semantics follow SQL filtering: comparisons do not match nulls. The engine prunes only when statistics prove no non-null value can satisfy a comparison, or a complete null count proves an `IS NULL`/`IS NOT NULL` test impossible.

Run `cargo run --manifest-path Cargo.toml -- fixtures/conservative.json` from this directory.
