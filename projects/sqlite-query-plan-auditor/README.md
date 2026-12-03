# SQLite Query-Plan Auditor

Compare captured `EXPLAIN QUERY PLAN` output without opening a database. The CLI accepts two captures and emits a deterministic JSON audit:

```sh
cargo run --manifest-path projects/sqlite-query-plan-auditor/Cargo.toml -- before.json after.json
cargo run --manifest-path projects/sqlite-query-plan-auditor/Cargo.toml -- before.txt after.txt
```

Use `-` for either input to read it from standard input. JSON accepts SQLite's four-column row arrays (`[id, parent, notused, detail]`) or row objects with `id`, `parent`, and `detail`, optionally wrapped in a `query_plan` or `rows` object. Text accepts the SQLite CLI tree rendering, pipe-delimited four-column rows, or one detail line per row. The tree rendering preserves parent/child relationships.

Normalization remaps unstable SQLite node IDs, discards the unused column, and canonicalizes whitespace while retaining table/index names, predicates, and detail evidence. The classifier recognizes table scans, indexed scans, index searches, covering indexes, temporary B-tree sorts, and materialization. Findings report table-specific index loss, added scans, covering-index loss, added index searches, temporary sort changes, and materialization changes. Materialization is reported as informational because it can either help or hurt depending on the query.

The parser is bounded to 1 MiB per input, 10,000 rows, 8 KiB per detail, and 256 levels of tree depth. Malformed rows, duplicate node IDs, dangling parents, cycles, and excessive input are rejected with an error.
