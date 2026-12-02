# Python Wheel Lock Auditor

An offline auditor for a deliberately bounded lock format and wheel filename metadata. It evaluates dependency markers and version constraints along reachable dependency paths, then compares locked wheel tags against one or more target interpreter/ABI/platform combinations. It never installs packages, accesses an index, invokes a build backend, or executes package code.

## Lock format

JSON is the canonical format (TOML with a top-level `[[package]]` array is also accepted). The input is limited to 4 MB, 50,000 package records, and 128 wheel filenames per package. Unknown fields are ignored; dependency values are exact/range strings or objects with `version` and optional `marker`.

```json
{"packages":[
  {"name":"app","version":"1.0","root":true,"dependencies":{"native":"~=2.1"}},
  {"name":"native","version":"2.2","wheels":["native-2.2-cp312-cp312-manylinux_2_17_x86_64.whl"]}
]}
```

When no record has `root: true`, roots are inferred as packages that are not dependencies of another eligible record. If a graph is only a cycle, every eligible record is treated as a root. `wheels` is optional, but a package with no wheel list cannot be platform-validated; the report states this through the absence of wheel evidence (it does not claim compatibility).

Target fields are `python_version`, `implementation`, `abi`, and `platform`; optional PEP 508 fields may also be supplied. Use `|` in `platform` to enumerate platform tags the deployment accepts, for example `manylinux_2_17_x86_64|manylinux2014_x86_64`.

```sh
python -m python_wheel_lock_auditor --lock fixtures/compatible.json \
  --target linux,python_version=3.12,implementation=cp,abi=cp312,platform=manylinux_2_17_x86_64
```

Output is canonical JSON with a report per named target, stable findings, dependency paths, graph edges, and a compatibility summary. Unsupported input and invalid wheel filenames are explicit diagnostics/findings. Unsupported wheel tags yield `NO_COMPATIBLE_WHEEL` with the tag-mismatch reason. Run `pytest -q`, `ruff check .`, and `mypy python_wheel_lock_auditor` when available.
