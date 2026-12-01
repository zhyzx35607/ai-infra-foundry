# Python Import Boundary

`python-import-boundary` statically discovers Python modules, extracts imports with the AST, resolves project-local dependencies, and reports cycles and layer-rule violations. It does not import or execute analyzed code. Discovery skips hidden directories and symlinks. Defaults limit analysis to 20,000 source files and 1 MB per file.

Install and run the CLI from this directory:

```sh
python3 -m venv "$TMPDIR/venv"
"$TMPDIR/venv/bin/pip" install -e .
"$TMPDIR/venv/bin/python" -m python_import_boundary ./src
```

Configuration is a JSON object. `layers` maps module prefixes to layer names, with the longest matching prefix taking precedence. `deny` rejects matching directed layer edges. `allow` creates a whitelist for each `from` layer that appears in the list.

```json
{
  "layers": {"api": "presentation", "core": "domain", "storage": "infrastructure"},
  "allow": [{"from": "presentation", "to": "domain"}],
  "deny": [{"from": "domain", "to": "infrastructure"}]
}
```

```sh
python -m python_import_boundary ./src --config import-boundaries.json
python -m python_import_boundary ./src --include-type-checking
```

The CLI writes sorted, indented JSON. It exits 0 when no cycles or layer violations are found, 1 when either is present, and 2 for invalid input or configuration. Unresolved imports and ambiguous module paths are reported in `diagnostics` without failing the command. Imports guarded by `TYPE_CHECKING` are omitted unless requested. Run `python3 -m ruff check .` and `python3 -m pytest -q` for lint and tests.
