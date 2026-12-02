# Python Async Cancellation Analyzer

A dependency-free Python AST analyzer for cancellation behavior in coroutine code. It extracts async function declarations, task creation sites, and await sites, then reports cancellation handlers that appear to consume cancellation, shield-like awaits, and cleanup paths that can defer delivery. Findings include line numbers, bounded path evidence, and confidence classifications. The analyzer reports syntax failures and selected unsupported control flow explicitly.

## Usage

Run `python -m cancel_analyzer.cli path/to/source.py` or pass directories to scan recursively. Output is deterministic JSON. The command exits with status 2 when a file cannot be parsed or read.

From this directory, run tests with `PYTHONPATH=. python3 -m pytest -q` and lint with `PYTHONPATH=. python3 -m ruff check cancel_analyzer tests/test_analyzer.py`.

The analysis is intentionally bounded and heuristic. It follows local syntax and direct await/task references, without evaluating dynamic dispatch or proving runtime behavior.
