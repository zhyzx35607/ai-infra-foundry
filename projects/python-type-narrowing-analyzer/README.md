# Python Type-Narrowing and Reachable-Branch Analyzer

A standard-library-only, intraprocedural analyzer for conservative type and literal narrowing. It recognizes `isinstance` with builtin classes, `is`/`==` comparisons against constants (including `None`), Boolean `and`/`or`/`not`, assignments from constants and tracked names, and terminating `return`, `raise`, `break`, and `continue` statements.

Diagnostics use stable rules: `TN100` marks unreachable statements or branches, `TN101` marks a definitely impossible predicate, and `TN102` marks a predicate implied by the facts on entry. Unsupported constructs, dynamic assignments, and tracked values passed to calls produce `unknown-flow` diagnostics; they discard affected facts so uncertain paths do not produce contradictions. Analysis is bounded to 1 MB per source, 100,000 AST nodes, and 2,000 files per invocation.

Run `python -m type_narrowing_analyzer file.py` (or pass directories) for JSONL output. Exit status is 1 when findings exist and 0 otherwise. From this directory, run `python -m pytest tests -q`.
