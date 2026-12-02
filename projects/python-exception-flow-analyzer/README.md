# Python Exception-Flow Analyzer

`exception-flow` performs bounded, syntax-only exception analysis. It parses files with `ast`; analyzed project code is never imported or executed. Its JSON output contains per-function raise summaries, call edges, uncertainty flags, and handler diagnostics.

Run from this directory with `python -m exception_flow fixtures/flow.py`. Limits are configurable with `--max-files`, `--max-nodes`, and `--max-call-depth`. The analysis recognizes explicit raises, calls to known built-in exception constructors, and project-local function calls. An unresolved call marks its containing function's summary uncertain. Handler matching uses known built-in and local exception inheritance where available; dynamic and incomplete cases are conservative.
