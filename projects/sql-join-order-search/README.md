# SQL join-order search

This crate parses a deliberately bounded SQL subset and chooses a join tree with dynamic programming.

```sh
cargo run --manifest-path projects/sql-join-order-search/Cargo.toml --offline < projects/sql-join-order-search/fixtures/join-query.json
```

The input is JSON containing `sql`, a `tables` map keyed by alias (or table name), and optional `search` settings. Each table has `rows`, optional `default_filter_selectivity` (default `0.1`), and optional `filter_selectivities` keyed by `qualified_column<operator>` or `qualified_column`. Search settings include `max_states` (default 100000), `algorithm` (`hash` or `nested_loop`), and cost coefficients.

The SQL subset accepts `SELECT ... FROM table [alias] [JOIN table [alias] ON alias.column = alias.column ...]* [WHERE alias.column op literal AND ...]`. Literals are numbers, single-quoted strings, and booleans. Joins must be qualified equality predicates. Filters accept `=`, `!=`, `<`, `<=`, `>`, and `>=`. Comma joins, OR, subqueries, expressions, and quoted identifiers are outside the grammar.

Hash cost is input-row processing plus right-side hash-build cost. Nested-loop cost is the product of input cardinalities times the pair coefficient. Equality join selectivity defaults to 0.1, while disconnected products use 1.0. The optimizer reports cumulative cost, local operator cost, intermediate rows, states explored, and whether the state budget truncated the search. When the budget covers base scans but not every subset, it returns the best complete plan discovered and sets `truncated`.
