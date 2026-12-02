# Python SQL Effects Analyzer

An AST-based, bounded intraprocedural analyzer for DB-API-style Python code. It tracks direct connection assignments and cursor aliases, recognizes writes, transaction calls, connection and transaction context managers, retry regions, and task creation or awaits that receive a database handle.

## Usage

```sh
python -m sql_effects_analyzer --format text path/to/code.py
python -m sql_effects_analyzer --format json path/to/project
```

Install with `python -m pip install -e .` to expose `sql-effects-analyzer`.

The JSON report sorts files and findings deterministically. Findings have source line and column and a `confidence` category. Unresolved connection and alias cases use low confidence. Analysis intentionally does not follow interprocedural values or infer the effects of dynamic SQL and complex control flow. Database factories and write methods are configurable through the Python `Config` API.

## Checks

Run `python -m pytest`, `ruff check .`, and `python -m compileall -q sql_effects_analyzer tests` from this directory.
