# Python Taint Auditor

A standard-library-only static analyzer that tracks configured source values through assignments, selected branches, and bounded direct function calls into configured sinks. It parses Python with `ast` and never imports or executes inspected code.

Policies are versioned JSON files with three string-array keys. See `python_taint_auditor/policy.json` for the default policy. Function expansion is bounded by `--max-depth` and `--max-steps`. Loops are analyzed once and reported as uncertainty diagnostics. Syntax errors, read failures, and oversized inputs are reported without stopping the scan.

Run with `python -m python_taint_auditor PATH [--format text|json] [--policy FILE]`. The command exits 1 when it finds a flow and 0 otherwise. Tests run with `python -m pytest` from this directory.
