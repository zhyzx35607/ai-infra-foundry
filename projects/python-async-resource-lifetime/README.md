# Python Async Resource Lifetime Analyzer

`async-resource-lifetime` statically follows configured resource acquisitions through async Python functions. It reports resources that remain live on explicit return, raise, or fallthrough exits. Branches are kept as separate abstract paths, `try` handlers and `finally` suites are analyzed, and `async with` bindings are treated as cleaned up on every body exit. Direct aliases are followed and lower confidence to `uncertain` because cleanup through either name may not be obvious at a use site.

Run it from this directory with `python -m async_resource_lifetime.cli PATH`. A path may be one Python file or a directory tree. Directory traversal is bounded by `--max-files` (default 1000). JSON output is deterministic and is the default. `--format text` prints concise findings. Exit status is 0 with no findings, 1 when findings exist, and 2 for invalid input or read errors.

The default summary recognizes `open_connection`, `open`, `acquire`, `connect`, and `ClientSession`, with their common close or release methods. Supply `--config config.json` to replace the defaults. A configuration contains `acquisitions`, mapping call names to objects with `resource` and `cleanup` fields, an optional generic `cleanup` mapping, and optional `max_paths` for the branch bound. For example:

```json
{
  "acquisitions": {
    "open": {"resource": "stream", "cleanup": ["close", "aclose"]}
  },
  "cleanup": {},
  "max_paths": 256
}
```

Reports include the acquisition location, exit kind and location, and acquisition-to-exit evidence. `definite` identifies straightforward named acquisitions. `uncertain` marks alias and ambiguous receiver cases that need review. This is a bounded AST analyzer, not a Python interpreter. Dynamic dispatch, interprocedural ownership transfer, implicit exceptions from arbitrary calls, and exhaustive cancellation scheduling are not inferred.
