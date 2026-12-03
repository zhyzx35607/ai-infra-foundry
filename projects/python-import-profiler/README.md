# Python Import-Time Profiler

Measure Python import costs in fresh subprocesses, reconstruct observed import edges, and summarize repeated work and import-time activity. The runtime has no third-party dependencies.

Run the offline checks from this directory with `python3 -m pytest -q` and `python3 -m compileall -q python_import_profiler tests`.

Profile a module list with repeated `--module` arguments or a UTF-8 file containing one dotted module name per line.

```sh
python3 -m python_import_profiler --module json --module pathlib --repeats 3
python3 -m python_import_profiler --modules-file modules.txt --path ./src --output profile.json
```

For a project root, discovery scans Python files under `src/` when present and otherwise under the root. Hidden directories, tests, docs, build output, virtual environments, and common tool caches are excluded. Only valid dotted Python identifiers are imported. Discovery is capped at 200 modules by default and can be adjusted with `--max-modules`.

Each target and repeat gets its own child process. Children run with `-S -X importtime`, a scrubbed environment, a fixed hash seed, no bytecode writes, and explicitly supplied project and system package search paths. User-site and site-customization startup are disabled. System `purelib` and `platlib` directories are added directly, while `.pth` extensions are not executed. Add any extra import directory with `--path`. Target imports remain normal Python imports, so they may have application side effects.

The report uses schema `python-import-profiler/v1`. Module rows include CPython self and cumulative import-time sums and means, observed import edges, and a dependency-first topological order. Package cumulative totals sum each reachable module's self time once within that package's graph. `repeat_self_us` reports self time observed after the first repeat of each target. `repeated_imports` and `import_calls` separately report calls made while modules are loading, split by whether the requested name was already in `sys.modules`. Those call durations are inclusive and include the profiler's Python-level import wrapper overhead.

Failures remain in `samples` with statuses such as `timeout`, `start_error`, `subprocess_error`, `protocol_error`, and `import_error`. Partial import-time records and audit events are retained when available. `--timeout` bounds each subprocess, while output capture, module discovery, repeats, and audit event counts all have hard limits.

Audit capture is disabled by default. Set `--audit-limit` to a value from 1 through 10 to retain a bounded sample of file, process-launch, and network-related audit events. Import-loader file reads and directory scans are omitted so the bounded sample can focus on module-triggered activity. Paths are shortened to their final components, and command or environment contents are not included. Enabling audit capture adds instrumentation overhead to timing.
