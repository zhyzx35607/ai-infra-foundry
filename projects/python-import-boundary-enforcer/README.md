# Python Import Boundary Enforcer

This tool statically scans Python source using `ast`. It never imports or executes analyzed code. It resolves project-local absolute and relative imports, including package initializers, and reports unresolved imports, strongly connected import cycles, and direct or transitive layer violations with shortest module paths and source-edge evidence.

Install and run from this directory:

```sh
python3 -m venv "$TMPDIR/venv"
"$TMPDIR/venv/bin/pip" install -e .
"$TMPDIR/venv/bin/python" -m python_import_boundary ./src --config rules.json
```

Rule files are JSON. `ownership` (or its alias `layers`) assigns package prefixes to layers, with the longest matching prefix winning. `deny` forbids a directed layer dependency. `allow` makes the listed target layers the only permitted cross-layer dependencies for the listed source layer. `exceptions` exempts an exact module-to-module dependency pair from boundary findings.

```json
{
  "ownership": {"app": "presentation", "domain": "business", "storage": "infrastructure"},
  "allow": [{"from": "presentation", "to": "business"}],
  "deny": [{"from": "business", "to": "infrastructure"}],
  "exceptions": [{"from": "domain.legacy", "to": "storage.adapter"}]
}
```

The CLI emits stable, sorted JSON. It exits 1 for boundary violations or cycles. `--unresolved` accepts `ignore`, `warn` (default), or `error`; unresolved imports are always included in diagnostics, and only `error` makes them fail the command. Invalid input exits 2. Imports under `TYPE_CHECKING` are omitted unless `--include-type-checking` is set. Scan limits default to 20,000 Python files and 1 MB per file.

Run focused checks with `python3 -m pytest -q` and `python3 -m ruff check .`.
