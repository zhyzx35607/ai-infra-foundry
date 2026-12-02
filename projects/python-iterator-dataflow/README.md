# Python Iterator Dataflow Analyzer

`iterator-flow` uses Python's AST to track generator expressions, recognized generator functions, and common iterator-producing calls through local assignments. It reports eager collection materialization, repeated loop traversal, and streams with no recognized terminal consumer. Diagnostics include source ranges, confidence, and a concise inferred dataflow path.

Run from this directory with `python -m pytest`, or invoke `PYTHONPATH=src python -m iterator_dataflow.cli --format json fixtures/pipeline.py`. The CLI accepts `--max-nodes` and `--max-aliases` to bound analysis. Output ordering is deterministic by source location and diagnostic code.

The analysis is intentionally local and bounded. It recognizes direct aliases, `for` loops, common collection constructors and terminal consumers. It does not model interprocedural effects or Python's dynamic rebinding semantics.
