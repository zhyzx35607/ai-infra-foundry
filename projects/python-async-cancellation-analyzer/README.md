# Python Async Cancellation Analyzer

A dependency-free Python AST analyzer for cancellation behavior in coroutine code. It extracts async function declarations, cancellation handlers, task creation sites, and await sites. Findings classify cancellation paths as swallowed, deferred, or converted, with source lines, bounded path evidence, and confidence levels. The analyzer reports syntax failures and selected unsupported control flow explicitly.

## Usage

Run `python -m cancel_analyzer.cli path/to/source.py` or pass directories to scan recursively. Output is deterministic JSON. The command exits with status 2 when a file cannot be parsed or read.

From this directory, run tests with `PYTHONPATH=. python3 -m pytest -q` and lint with `PYTHONPATH=. python3 -m ruff check cancel_analyzer tests/test_analyzer.py`.

The analysis is intentionally bounded and heuristic. It follows local syntax and direct await/task references, without evaluating dynamic dispatch or proving runtime behavior.
