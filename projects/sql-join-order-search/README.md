# SQL join-order search

This standalone planner parses a bounded SQL subset, estimates intermediate cardinalities, and searches join trees with subset dynamic programming. It does not connect to a database server.

Run with a JSON file or pipe JSON on standard input.

```sh
cargo run --offline --manifest-path projects/sql-join-order-search/Cargo.toml -- projects/sql-join-order-search/fixtures/join-query.json
cargo run --offline --manifest-path projects/sql-join-order-search/Cargo.toml -- < projects/sql-join-order-search/fixtures/join-query.json
```

## SQL subset

Queries use `SELECT ... FROM table [alias]` followed by zero or more `JOIN table [alias] ON alias.column = alias.column` clauses. `AS` may precede an alias. Each join requires at least one equality predicate, and each predicate must connect two distinct aliases. A `WHERE` clause supports predicates joined with `AND`. Filter operators are `=`, `!=`, `<`, `<=`, `>`, and `>=`. Filter values are finite numbers, single-quoted strings with doubled-quote escaping, or booleans. Identifiers use ASCII letters, digits, and underscores, and columns must be qualified by an alias.

Comma joins, `OR`, subqueries, expressions, quoted identifiers, non-equality joins, and unqualified columns are outside the grammar. A single-table query is supported. Disconnected join components are combined as cross joins.

## Input model

The JSON object contains `sql`, a `tables` map keyed by alias or table name, and optional `search` settings. Each table entry provides `rows` and may set `default_filter_selectivity` (default `0.1`) or `filter_selectivities`. Filter selectivities use keys such as `c.region=` or `c.region`, with predicate-specific keys taking precedence over column defaults. Keys are matched case-insensitively.

Search settings include `algorithm` (`hash` or `nested_loop`), `default_join_selectivity` (default `0.1`), `join_selectivities`, `cost`, `max_states` (default `100000`), and `max_candidates` (default `1000000`). Join-selectivity keys use `alias.column=alias.column`, for example `c.id=o.customer_id`. Keys are matched case-insensitively and without surrounding whitespace.

The cost model exposes `scan_cpu_per_row`, `filter_cpu_per_row`, `hash_cpu_per_row`, `hash_build_per_row`, `nested_loop_pair_cost`, and `startup_cost`. Hash joins process both inputs and charge build cost for the smaller input. Nested-loop joins charge per estimated input-row pair. The default scan, filter, hash-processing, hash-build, and nested-loop coefficients are `1`, `0.2`, `1`, `0.5`, and `1`. Startup cost defaults to zero. All coefficients must be finite and nonnegative. Predicate selectivities must be between zero and one.

`max_states` caps scan and join-subset states. `max_candidates` caps evaluated DP partitions. When either limit interrupts the search, the planner returns a valid deterministic left-deep plan in input table order and sets `truncated` to true with `strategy` set to `bounded_fallback`. The fallback requires linear work in the number of input tables. Complete searches use `dynamic_programming`.

The JSON output contains a plan tree with intermediate rows, cumulative and local operator costs, and a numeric explanation for each scan and join. It also reports explored states and partition candidates, estimated result rows, total cost, search strategy, and truncation status. Repeated runs with the same request produce deterministic output.
