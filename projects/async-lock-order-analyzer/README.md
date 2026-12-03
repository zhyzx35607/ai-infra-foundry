# Async Lock-Order Analyzer

Offline Python AST analysis for potential deadlocks caused by inconsistent asynchronous lock acquisition. The analyzer follows nested `async with` blocks, `await lock.acquire()`, branches, and bounded async helper summaries. It never imports or executes analyzed code. Alias mappings allow source-specific names to share a lock identity; unresolved awaited calls and analysis limits are explicit diagnostics.

Run the offline test suite with `python3 -m pytest -q`. Run the CLI with:

```sh
python3 -m async_lock_analyzer --format json --max-depth 8 --alias cache_lock=cache path/to/python/tree
```

JSON findings include deterministic graph edges, strongly connected components with source locations, acquisition paths, confidence, and unsupported or limit diagnostics. A cycle means a possible risk, not a proof of a runtime deadlock.
