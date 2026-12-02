# Python Regular-Expression Complexity Auditor

The auditor scans Python ASTs for literal regular expressions passed to `re.compile`, common `re` matching functions, and matching or substitution methods on variables assigned a literal compiled expression. It never executes analyzed code. Dynamic expressions it cannot resolve are skipped.

Patterns are parsed with a bounded structural scanner. Findings identify the Python call span and the relevant regex construct. Structural nested repetition is reported separately from heuristic wildcard and overlapping-alternative risks. The scan truncates regex analysis at 4096 characters and stops descending groups beyond 128 levels.

Run the focused tests with `python -m pytest`. Run lint with `ruff check regex_auditor tests` and type checking with `mypy regex_auditor`. The CLI accepts files or directories:

```sh
python -m regex_auditor --format json --min-severity medium path/to/source
```

JSON output is deterministic and includes source locations, rule, explanation, severity, and confidence. The CLI exits with status 1 when it reports findings.
