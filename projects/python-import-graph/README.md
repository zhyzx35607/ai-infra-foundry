# Python Import Graph

This package builds a static graph of local Python imports. It reads source with `ast` and never imports or executes analyzed code. Each import record retains its source span, import form, relative level, and imported names. Resolution supports multiple roots, implicit namespace packages, and explicit ambiguity policy.

```sh
python3 -m venv "$TMPDIR/venv"
"$TMPDIR/venv/bin/pip" install -e .
python -m python_import_graph src
python -m python_import_graph src --changed src/pkg/core.py
```

`ImportGraph.build()` performs an initial scan. `update(paths)` rescans only the supplied existing Python files, removes deleted files, refreshes resolution against the known module set, and returns the changed paths plus all reverse dependents. `scanned_paths` identifies files actually parsed during the most recent update. The CLI emits the graph, resolution diagnostics, scan list, and invalidation plan as JSON.

Run `python3 -m ruff check .`, `python3 -m mypy python_import_graph`, and `python3 -m pytest -q` from this directory.
