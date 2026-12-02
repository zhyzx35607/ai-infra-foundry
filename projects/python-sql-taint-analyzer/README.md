# Python SQL Taint Analyzer

A bounded Rust CLI that identifies untrusted Python values used to construct SQL text passed to DB-API execution methods. It recognizes common request, input, command-line, and environment sources, assignments, f-strings, string concatenation, helper-function arguments and returns, and simple sanitizing conversions.

Run the analyzer with `cargo run --offline --manifest-path Cargo.toml -- [OPTIONS] FILE.py`. Use `--json` or `--format json` for deterministic JSON output. Limits default to 1 MiB per file, nesting depth 128, and 100,000 analysis steps. Override them with `--max-bytes`, `--max-depth`, and `--max-steps`. Add `--sink NAME` to recognize additional call expressions.

The analyzer uses a conservative bounded structural scan rather than executing Python. Findings contain stable content-derived identifiers, source and sink locations, confidence, and a source-to-sink path. Parameterized DB-API calls with a separate arguments tuple are treated as safely bound.
