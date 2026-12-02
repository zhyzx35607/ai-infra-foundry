# Python Taint Flow

A standard-library-only, bounded AST analyzer for configured source-to-sink flows. It follows names through assignments and aliases, selected branches, returns, and bounded direct calls. Configured sanitizer calls clear taint. The analyzer never imports or executes scanned code.

Run `python -m python_taint_flow PATH --format json`. Use `--policy FILE` for a version-1 JSON policy with string arrays named `sources`, `sinks`, and `sanitizers`. `--severity LEVEL` reports findings at that severity or higher. The built-in policy covers common input, HTML escaping, shell quoting, and dynamic-code, shell, and database sinks. Findings include source/sink locations, an explainable path, severity, confidence, and any relevant diagnostics. Analysis depth and statement budget are bounded with `--max-depth` and `--max-steps`.

The command exits 1 when selected findings remain and 0 otherwise. Run checks from this directory with `python -m pytest` and `ruff check .`.
