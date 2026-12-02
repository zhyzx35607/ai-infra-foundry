# Python Dependency Constraint and Lock Planner

This tool resolves requirements against supplied package-release metadata. It performs no network access and does not invoke pip. Candidate order, dependency propagation, and JSON output are deterministic. The search limit bounds candidate attempts.

Run the behavioral fixtures from this directory after installing the project in editable mode:

```sh
python -m python_dependency_lock_planner resolve fixtures/resolve.json
python -m python_dependency_lock_planner explain fixtures/conflict.json
```

The request is a JSON object with `python_version`, an optional positive `search_limit`, a `requirements` array of PEP 508-style requirement strings, and a `packages` array. Each package record has a `name` and a `versions` array. A release has a `version` and an optional `dependencies` array of requirement strings. Extras activate dependencies whose requirement metadata declares those extras. Markers are evaluated against the requested Python version.

The `resolve` command emits a lock plan with selected versions, dependency edges, and decision provenance. Its JSON is stable for identical input. The `explain` command reports a minimal conflicting root-requirement set when resolution fails. Both commands emit JSON errors to standard error and return a nonzero status for invalid input or a failed resolution.

The metadata is intentionally fixture-driven. Provide all package versions and dependency declarations needed by the request so a plan can be reproduced offline.
