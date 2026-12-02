# Python Subprocess Isolation Policy Planner

This package validates declared task requirements and emits deterministic JSON describing a candidate subprocess launch. It does not create a process, change OS policy, or make isolation active. A runtime must treat each control classification as a negotiation result and install the corresponding mechanism before execution.

The task schema has `command` (non-empty argv), absolute `working_directory`, optional absolute `read_paths` and `write_paths`, an explicit `environment` map (the complete replacement environment), and positive `limits` (`timeout_seconds`, `memory_bytes`, `cpu_seconds`, `process_count`). Paths reject parent traversal and NULs. Environment values are strings; names follow the portable identifier form. Unknown fields are rejected.

Run `python -m python_isolation_planner --explain < request.json` from this directory. The JSON document contains `task` and optional `platform`; platform capability values can be supplied to make planning reproducible. Without `--explain`, control details and gaps are omitted. Neither mode executes the command.

`enforceable` means the runtime can apply the stated launch behavior directly (environment replacement or timeout supervision); timeout still requires a supervising runtime. `advisory` means an OS mechanism exists on the reported platform, but this planner did not configure it. `unsupported` means no enforcement mechanism is available or implemented. Filesystem boundaries are always unsupported here: path lists describe requested access only. Resource controls are reported as advisory where rlimits or Windows job objects exist, otherwise unsupported; they are never labeled enforceable by this planner.

Validate with `python -m pytest projects/python-isolation-planner/tests`, `ruff check projects/python-isolation-planner`, and `mypy projects/python-isolation-planner/python_isolation_planner`.
