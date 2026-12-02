# Python Resource Ownership Analyzer

`resource-ownership` performs bounded, AST-based resource lifetime analysis without
executing analyzed code. It follows aliases through assignments and branches, checks
function exits for live resources, models context-manager cleanup and `finally`, and
reports acquisition, exit, and reassignment locations with a path trace. Function-level
CFG summaries list statement kinds and source lines.

Built-in summaries cover `open`, `Path.open`, common locks, `acquire`, `release`,
`close`, and `unlock`. Additional call effects can be supplied as `--summary
CALL=EFFECT`, where effects include `acquire`, `returns`, `release:N`, and `transfer:N`.
Argument indexes are zero-based. Unknown calls receiving a live resource are treated as
ownership escape.

Run with `python -m resource_ownership_analyzer [--format text|json] PATH...`.
Limits include `--max-files`, `--max-bytes`, `--max-paths`, and
`--max-loop-iterations`. Any limit that truncates analysis is included in the report.

Run checks with `python -m pytest` and `ruff check .` from this directory.
