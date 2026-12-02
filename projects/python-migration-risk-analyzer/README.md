# Python Migration Risk Analyzer

An offline static analyzer for Python migration histories. It parses source with
`ast`; it never imports migration files, runs migration functions, or connects
to a database.

The extractor recognizes literal module-level `revision` / `down_revision`
attributes (plus `migration_id` / `depends_on`), including tuple or list parent
sets. It recognizes common schema calls by their final function name:
`drop_table`, `drop_column`, `drop_index`, `drop_constraint`, `delete_table`,
`execute`, `executescript`, `run_sql`, `raw_sql`, and common create/alter calls.
Raw SQL is only classified when passed as a literal string; dynamic SQL is
reported as potentially irreversible because its effects cannot be established
statically. Other operation names are intentionally not guessed.

```sh
python -m python_migration_risk_analyzer path/to/migrations
```

The command prints compact deterministic JSON with graph nodes and edges,
migration heads, and findings containing stable codes and source locations. It
returns status 1 when errors are found and status 0 otherwise.

Run the local test and lint suite from this directory with `python -m pytest`
and `ruff check .`. Inputs are bounded to 1 MB per file, 100,000 AST nodes per
file, and 10,000 Python files per scan.
