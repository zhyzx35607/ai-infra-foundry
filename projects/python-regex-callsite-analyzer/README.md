# Python Regex Call-Site Analyzer

A dependency-free static analyzer for Python regular-expression call sites. It reports call source ranges, locally-known patterns, basic input provenance, and heuristic complexity indicators. `elevated` risk is a pattern-shape estimate; it does not establish that a request is exploitable.

Run from this directory:

```sh
PYTHONPATH=. python3 -m regex_analyzer --format json tests/fixtures/sample.py
PYTHONPATH=. python3 -m unittest discover -s tests
```

Reports distinguish `input_flow` (`untrusted` or `unresolved`) from `risk` (`low`, `elevated`, or `unknown`). Traversal is capped with `--max-nodes`; exceeding the cap is disclosed in `bounded.truncated`. Propagation is local and conservative; unknown expressions and dynamic patterns remain unresolved.
