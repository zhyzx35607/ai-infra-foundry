# SQLite Query-Plan Auditor

Compare captured `EXPLAIN QUERY PLAN` output without opening a database. Input may be SQLite's four-column row arrays encoded as JSON or one EQP detail line per row as text.

```sh
cargo run --manifest-path projects/sqlite-query-plan-auditor/Cargo.toml -- before.json after.json
cargo run --manifest-path projects/sqlite-query-plan-auditor/Cargo.toml -- before.txt after.txt
```

Use `-` for either input to read it from standard input. JSON accepts an array of `[id, parent, notused, detail]` rows or an object containing a `query_plan` or `rows` array. Each report includes normalized nodes, classified operations, and ordered findings. Node IDs are remapped by input order, and detail whitespace is canonicalized.

The parser limits input to 1 MiB, plans to 10,000 rows, and each detail to 8 KiB. Classifications include table scans, index searches, covering indexes, temporary B-tree sorts, and materialization. Findings identify added scans, lost index searches, added index searches, and temporary sort changes with plan evidence.
