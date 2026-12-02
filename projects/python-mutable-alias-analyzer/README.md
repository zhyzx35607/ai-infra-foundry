# Python Mutable-Alias Analyzer

`mutable-alias-analyzer` traces mutable values through Python assignments, destructuring, containers, bounded same-module function summaries, closures, and common mutating methods. Findings include the alias path, confidence, and source locations.

Run from this directory with `python -m mutable_alias_analyzer --format json path/to/source.py`. Text output is the default. `--exclude TEXT`, `--max-files`, `--max-bytes`, and `--max-call-depth` control traversal. Add `# alias-analyzer: ignore` to suppress all findings at a source line, or `# alias-analyzer: ignore mutation,alias` to suppress selected finding kinds.

The analyzer intentionally uses a bounded, flow-insensitive set of abstract origins for control-flow joins. Unknown calls receiving tracked mutable values are reported at low confidence.

Run tests with `python -m pytest tests -q` and lint with `python -m ruff check .`.
