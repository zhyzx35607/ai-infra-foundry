# Python Taint Flow

A standard-library-only, bounded AST analyzer for configured source-to-sink flows. It follows names through assignments and simple aliases, selected branches, function parameters and return values, and bounded direct calls. Configured sanitizer calls clear taint. The analyzer never imports or executes scanned code.

Run `python -m python_taint_flow PATH --format json`. Use `--policy FILE` for a version-1 JSON policy with string arrays named `sources`, `sinks`, and `sanitizers`; names match dotted Python AST expressions exactly. Sources can be calls such as `input` and `request.args.get` or attributes such as `request.json`. Sanitizers match calls, while sinks inspect positional and keyword arguments. An optional `severity` sets the severity assigned to every finding. The built-in policy covers common input, HTML escaping, shell quoting, and dynamic-code, shell, and database sinks.

Findings include source and sink locations, a stable path through assignments, parameters, and returns, severity, confidence, and relevant diagnostics. Loops are analyzed once, with iterable taint conservatively passed to the loop target. Unsupported object state, closures, async calls, and other approximations are reported as diagnostics and lower finding confidence. Analysis depth, AST node count, and source size are bounded with `--max-depth`, `--max-steps`, and a one-megabyte input limit.

The command exits 1 when selected findings remain and 0 otherwise. Run checks from this directory with `python -m pytest` and `ruff check .`.
