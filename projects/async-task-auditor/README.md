# Async Task Auditor

`async-task-auditor` scans Python files with the standard-library AST and reports `asyncio.create_task` and `ensure_future` calls whose tasks have no recognized lifecycle handling. It follows direct aliases and simple assignment branches, recognizes awaits, `gather`, cancellation, returns, common container insertion, and `asyncio.TaskGroup` scopes. Findings include stable rule IDs, source spans, confidence, and evidence.

Run from a checkout or install the package with `pip install -e .`.

```sh
python -m async_task_auditor src/ --exclude '**/generated/**'
python -m async_task_auditor src/ --format json
```

Text and JSON output are sorted by path and source position. Exit status is `0` when clean, `1` when findings exist, and `2` for input or I/O errors. `--exit-zero` keeps machine-readable reports from changing the exit status. Exclusions can be repeated and match either the displayed path or filename.

The analysis is intentionally limited to common intraprocedural patterns. It does not infer ownership transferred through arbitrary helper calls or dynamic Python behavior.
