# pyproject-resolver

`pyproject-resolver` audits dependency declarations and lock metadata without
installing packages, invoking a build backend, or running build hooks. It is
intended for fast, deterministic checks in repository automation.

Run it from this directory (or set `PYTHONPATH` to this directory):

```sh
python -m pyproject_resolver --project /path/to/project
python -m pyproject_resolver --project /path/to/project/pyproject.toml \
  --constraints /path/to/constraints.txt --lock /path/to/lock.json
```

`--project` accepts either a project directory or a `pyproject.toml` path. If
`--lock` is omitted, `lock.json` in the project directory is used when present.
Constraints use one PEP 508 requirement per line; blank lines and `#` comments
are ignored. Lock metadata uses the bounded JSON shape below:

```json
{
  "packages": [
    {"name": "httpx", "version": "0.27.0", "extras": [], "marker": ""}
  ]
}
```

The tool reads PEP 621 `[project].dependencies` and optional dependencies, and
supports requirement names, extras, version specifiers, and a bounded set of
environment markers. It reports version-range intersections, applicable lock
pins, and lock metadata mismatches. Unsupported syntax is an explicit parser
diagnostic; this tool does not attempt to resolve indexes or infer transitive
dependencies.

Output is one JSON object with a deterministically ordered `findings` array.
Each finding has a stable `code`, normalized `package`, explanation, and source
`locations`. Exit status is `0` when clean, `1` when consistency findings exist,
and `2` for invalid input or unsupported syntax.

Run the behavioral suite with `pytest -q` and lint with
`ruff check projects/pyproject-resolver` from the repository root, or run the
same commands from this project directory as required by the workspace.
