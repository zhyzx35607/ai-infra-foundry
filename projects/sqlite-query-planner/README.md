# SQLite Query Plan Regression Analyzer

Capture read-only SQLite `EXPLAIN QUERY PLAN` output into JSONL and compare normalized access paths. The parser retains node identifiers and source details for diagnostics while comparing table-level structural attributes, avoiding false alarms from SQLite's changing wording and IDs.

```sh
python -m venv "$TMPDIR/venv"
"$TMPDIR/venv/bin/pip" install -e .
sqlite-query-planner fixtures
sqlite-query-planner baseline fixtures/indexed.db "SELECT * FROM events WHERE category='type-3'" /tmp/plan.jsonl
sqlite-query-planner compare /tmp/plan.jsonl fixtures/scan.db "SELECT * FROM events WHERE category='type-3'"
sqlite-query-planner benchmark fixtures/indexed.db --iterations 1000
```

`baseline` appends a versioned normalized record. `compare` returns 0 for equivalent access paths, 1 for a regression, and 2 for invalid input. `capture` opens the database in SQLite read-only mode, bounds SQL length, query execution time through a progress handler, and plan node count. The fixture generator creates deterministic indexed and unindexed databases. The benchmark reports capture throughput.
