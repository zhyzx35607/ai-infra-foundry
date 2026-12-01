# SQL Cardinality Estimator

A compact, offline estimator for a deliberately bounded SQL subset: `SELECT ... FROM table [AS alias], ... WHERE` with `AND`, comparisons, equality joins, and `IS [NOT] NULL`. Identifiers in predicates must be qualified. `JOIN ... ON`, OR, functions, subqueries, and non-finite numeric values are rejected or unsupported.

Statistics are JSON with table row counts and per-column distinct counts, null fractions, and optional cumulative histograms. Histograms are numeric and provide bucket cumulative fractions used for equality/range estimates. Missing column statistics use documented fallback selectivities and lower confidence. The estimator reports independence assumptions, diagnostics, confidence, and intermediate relation sizes.

Run `cargo test --manifest-path projects/sql-cardinality-estimator/Cargo.toml`. Run the CLI with `cargo run --manifest-path projects/sql-cardinality-estimator/Cargo.toml -- projects/sql-cardinality-estimator/fixtures/multi_join.json`, or pass `-` and provide the JSON input on stdin.
