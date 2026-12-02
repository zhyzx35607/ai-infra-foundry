# Python Type-Narrowing Analyzer

`type-narrow` is a dependency-free static analyzer for annotated locals and parameters, PEP 604 and `typing.Union`/`Optional` types, `isinstance` branches, and class/value/wildcard `match` cases. It tracks intraprocedural branch state, joins union members, checks declared class fields, and reports unsupported loop/exception/context-manager control flow rather than silently treating it as analyzed.

Run from the repository root with `PYTHONPATH=projects/python-type-narrowing-analyzer python3 -m type_narrowing_analyzer.cli sample.py` or add `--format json`. Use `-` as the source to read stdin. Diagnostics use one-based line and column locations and include the inferred receiver type and reasoning. Exit status is 0 with no diagnostics, 1 when diagnostics are emitted, and 2 for input errors.

The supported subset intentionally does not model Python's runtime semantics, inheritance, descriptors, mutation, or arbitrary expressions as precise types. Class annotations are treated as available members. Unknown names conservatively produce unknown inferred types. Loops and try/with statements produce explicit unsupported-syntax diagnostics.

Run tests with `python3 -m pytest projects/python-type-narrowing-analyzer/tests` and lint/format checks with Ruff over the project directory.
