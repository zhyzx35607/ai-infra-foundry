# Python Public API Typing Compatibility Analyzer

`typing-compat BEFORE AFTER` compares Python source snapshots without importing or executing them. It extracts public top-level functions, classes, methods, and explicit `from ... import ...` re-exports, then classifies annotation and call-signature changes. `__all__` controls exports when it is a literal collection; otherwise underscore naming rules apply. Use `--include-private` to include underscored declarations.

Reports have deterministic `text` and `json` forms (`--format json`). Findings include category, impact (`breaking` or `unresolved`), and source range when available. Dynamic annotation expressions and call-created public bindings are reported as unresolved. The analysis is intentionally conservative: it recognizes unions, Optional, and generic constructors syntactically and does not resolve aliases through imports or infer arbitrary class inheritance.

Run from this directory with `python -m pytest`, `ruff check .`, and `python -m compileall -q python_typing_compat_analyzer`.
