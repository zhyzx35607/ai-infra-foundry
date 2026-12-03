# Python Exception-Flow Analyzer

`exception-flow` performs bounded, syntax-only exception analysis. It parses source with Python's standard `ast` module and never imports or executes analyzed project code. The analyzer reports per-function exception summaries, project-local call edges, handler matching, and uncertainty for unresolved calls.

Run the CLI from this directory:

```sh
python -m exception_flow fixtures/flow.py
```

The CLI writes deterministic JSON to standard output. The output includes a schema version, effective analysis limits, function flows, and diagnostics. Raise summaries preserve the raise location, origin function, and interprocedural call trace so propagated errors can be traced to their source. Handler diagnostics identify matching raises and report handlers that have no matching exception or are shadowed by an earlier handler.

Configure resource bounds with `--max-files`, `--max-nodes`, and `--max-call-depth`. The package API exposes the same limits through `AnalysisConfig` and the analyzer through `Analyzer.analyze(paths)`. Explicit raises, known built-in exception constructors, and declared project-local exception inheritance participate in matching. Calls the analyzer cannot resolve are marked uncertain.

Run the focused tests from the repository root with:

```sh
python -m pytest projects/python-exception-flow-analyzer/tests -q
python -m compileall -q projects/python-exception-flow-analyzer
```
