# Python match coverage analyzer

Run `python analyzer.py [--format text|json] [--budget N] FILE...` to analyze structural pattern matching without importing or executing the input files. JSON output is stable and findings include one-based source line and column numbers.

The analyzer proves literal subsumption and recognizes finite enum-like domains from simple local `Enum`, `IntEnum`, or `StrEnum` declarations paired with function parameter annotations. Guards never contribute to coverage. Other domains, including sequences, mappings, class patterns, and dynamic expressions, are reported as unknown unless an unguarded wildcard makes the match exhaustive. This intentionally favors unknown results over unsupported exhaustiveness claims.

Run tests with `python -m unittest discover -s tests -v` from this directory.
