# Python Regex Risk Auditor

Static Python source analysis for regex structures that can cause excessive backtracking. The scanner parses Python with `ast`, extracts constant regex strings from common `re` calls and assigned compiled patterns, and never evaluates source or invokes a regex engine.

The bounded structural parser reports nested repetitions, repeated overlapping alternatives, and repeated wildcards. Findings include call-site spans, severity, confidence, and a suggested near-miss input shape. Dynamic patterns are skipped. Unsupported or malformed regex constructs produce explicit diagnostics.

Run tests and lint offline with `python3 -m pytest`, `ruff check regex_auditor tests`, and `mypy regex_auditor`.

```sh
python3 -m regex_auditor --format json --exclude 'generated/**' src/
```

The CLI accepts files and directories, repeatable `--exclude` glob patterns, `--min-severity`, and JSON or text output. Exit status is 1 when findings exist and 2 when diagnostics exist without findings. Analysis is conservative and does not prove runtime complexity. Regex syntax outside the parser's supported subset is diagnosed rather than interpreted.
