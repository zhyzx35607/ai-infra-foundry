# Python Lock Auditor

`python-lock-auditor` checks PEP 621 runtime and optional dependency declarations against a lockfile without installing dependencies, invoking build backends, or executing project code. It emits a stable JSON report containing reachable graph nodes and edges, cycles, diagnostics, and consistency findings.

Supported bounded lock formats are Poetry `poetry.lock`, PDM `pdm.lock`, Pipenv `Pipfile.lock`, JSON objects with a `packages` array, and exact-pin requirements lock files. Inputs are limited to 4 MB and locks to 50,000 packages. URLs, dynamic dependency metadata, includes, and pip options are rejected explicitly.

```sh
python -m python_lock_auditor --project /path/to/project
python -m python_lock_auditor --project ./ --lock poetry.lock --extra test \
  --env python_version=3.12 --fail-on warning
```

Use `--severity CODE=LEVEL` to set a finding level to `error`, `warning`, or `info`. The default `--fail-on error` returns status 1 for error findings, status 0 for clean reports, and status 2 for malformed or unsupported input. Reports use canonical package names and deterministic ordering.

Run checks from this directory with `pytest -q`, `ruff check .`, and `mypy python_lock_auditor` when mypy is installed.
