# Python Import Cost Profiler

Capture CPython import startup records in a fresh subprocess, retain invocation and interpreter metadata, aggregate module/package costs, and compare captures with stable threshold-based classifications. Uses only the standard library at runtime.

Run checks from this directory with `python3 -m pytest` and `ruff check import_cost_profiler tests`.

```sh
python3 -m import_cost_profiler profile --code 'import json; import pathlib' --timeout 10 --output profile.json
python3 -m import_cost_profiler diff baseline.json candidate.json --regression-us 500 --regression-percent 15
```

`-X importtime` reports microseconds as inclusive/self pairs and indents nested imports. The profiler maps indentation to the closest preceding importer, retaining a deterministic tree and summing each observed module's self time into its dotted package prefixes. To distinguish first-import work from repeated cached imports, the structured output includes `cached_imports` with `available: false` and null `count` and `time_us` values. CPython's `-X importtime` emits first-load records but does not report `sys.modules` cache hits, so repeated imports appear only as first-load work and cache-hit activity is explicitly unavailable. Timeout is bounded to 300 seconds; code is passed as one subprocess argument and never through a shell.
