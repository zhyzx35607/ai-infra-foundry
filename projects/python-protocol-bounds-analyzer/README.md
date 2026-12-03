# Python Binary-Protocol Parser Bounds Analyzer

`protocol-bounds` uses Python's AST to find parser functions and trace values read from
binary buffers into allocation, slicing, repetition, and read operations. It reports
statically inferred bounds separately from unknown or unresolved flows. Findings are
review aids and do not prove arbitrary Python programs safe.

Run it from this directory with:

```sh
python -m protocol_bounds --format json fixtures
python -m protocol_bounds --format text path/to/parser.py
```

Directories are scanned recursively for `.py` files. JSON output contains scanned files,
source-located findings, and input or syntax errors. Each finding includes the sink, the
inferred upper bound when known, a confidence level, and a reason describing the analysis
result.

The analyzer is intentionally intra-function and conservative. It recognizes common
binary reads and integer conversions, direct clamps and comparison guards, and simple
minimum or maximum expressions. It does not execute code, resolve arbitrary helper
functions, or model dynamic Python behavior.
