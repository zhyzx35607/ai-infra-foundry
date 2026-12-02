# Python marker matrix planner

An offline planner for local dependency metadata. It evaluates a documented, bounded subset of PEP 508 markers, expands declared Python, implementation, operating-system, and architecture axes, and reports active/inactive dependencies, missing required-package coverage, version conflicts, and unsupported metadata. It never installs packages or contacts package indexes.

## Input

Pass a UTF-8 JSON file to `python -m python_marker_matrix_planner FILE.json` (or the installed `python-marker-matrix-planner` command). Example shape:

```json
{
  "matrix": {
    "python_versions": ["3.10", "3.11.4"],
    "implementations": ["cpython", "pypy"],
    "operating_systems": ["Linux", "Windows"],
    "architectures": ["x86_64"]
  },
  "required_packages": ["app", "tomli"],
  "requirements": [
    {"name": "app", "version": "1.0", "dependencies": [
      {"name": "tomli", "version": "2.0", "marker": "python_version < '3.11'"}
    ]}
  ]
}
```

Requirements may contain `name`, optional `version`, `marker`, `extras`, and recursive `dependencies`. Markers support comparisons (`==`, `===`, `!=`, `<`, `<=`, `>`, `>=`, `in`, `not in`), parentheses, `and`, and `or` (`and` binds more tightly). Comparison values must be quoted strings. Supported variables are `python_version`, `python_full_version`, `implementation_name`, `sys_platform`, `platform_system`, `platform_machine`, `os_name`, and `extra`. Python version variables use numeric dot-component ordering with zero padding; other variables compare as strings. Marker strings are bounded to 4096 characters, 512 tokens, and 64 nesting levels. Unknown variables, malformed syntax, and missing environment values become per-environment diagnostics and deactivate that requirement.

The matrix product is limited to 256 environments and requirement records to 10,000. Results use sorted JSON keys and stable sorted report entries. A package is reported as conflicting when active records specify more than one distinct version in an environment. `required_packages` names are normalized for coverage checks.

## Checks

Run `python3 -m pytest -q` and `python3 -m ruff check .` from this directory.
