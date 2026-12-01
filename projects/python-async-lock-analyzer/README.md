# Python Async Lock Analyzer

A standalone, bounded static analyzer for possible `asyncio.Lock` ordering cycles. It parses Python ASTs only; analyzed code is never imported or executed. It follows sequential statements, nested `async with` blocks, common branches, explicit `await lock.acquire()`, and simple async helper summaries. Dynamic acquisitions and path-dependent constructs are reported as unsupported so their omission is visible.

```sh
python -m async_lock_analyzer --format json path/to/source
python -m async_lock_analyzer --exclude generated --max-files 200 path/to/source
```

The JSON output has deterministic edge, SCC cycle, and unsupported-syntax arrays. A cycle is a possible deadlock, not proof: lock aliases, scheduling conditions, reentrancy, and arbitrary helper effects are outside the bounded model. Lock identities are syntactic expressions, so use consistent names for shared locks.
