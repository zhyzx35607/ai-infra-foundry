# SQL Index Candidate Advisor

An offline Python CLI that extracts and ranks B-tree index candidates from a bounded SQL workload and table statistics. It uses only the standard library at runtime.

## Input

Pass one JSON document with `queries` and `tables` arrays. Each query has a unique `id`, a `sql` string, and a nonnegative `frequency`. Each table has `name`, `rows`, `bytes_per_row`, a `columns` map of column names to average byte widths, and optional nonnegative `write_rate`.

The supported query subset is SELECT with FROM/JOIN references, simple equality/range/LIKE/IN predicates joined with AND, and bare ORDER BY columns with optional ASC or DESC. OR, subqueries, CTEs, set operations, expressions, and unsupported clauses are reported in diagnostics. Candidate indexes are deduplicated by table and ordered column tuple. A filter and ordering on the same table also produce a composite candidate, retaining its leftmost prefix as a separate candidate.

The score is workload frequency-weighted benefit minus estimated write maintenance cost. Estimated storage is row count multiplied by the sum of indexed column widths. These are ranking heuristics, not execution-plan estimates.

## Run

```sh
PYTHONPATH=. python3 -m sql_index_advisor.cli fixtures/workload.json --storage-budget-bytes 2000000
PYTHONPATH=. python3 -m pytest -q
ruff check .
```

Output includes ranked recommendations, their query evidence and access patterns, rejected candidates with reasons, and unsupported-query diagnostics.
