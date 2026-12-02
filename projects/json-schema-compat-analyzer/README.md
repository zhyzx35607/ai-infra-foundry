# JSON Schema Compatibility Analyzer

This crate compares old and new JSON Schemas in both consumer directions. It reports each finding with an instance JSON Pointer and classifies its likely effect as `breaking`, `widening`, `narrowing`, or `indeterminate`. Request compatibility asks whether the new server accepts requests valid under the old contract. Response compatibility asks whether old clients can consume responses valid under the new contract.

The analyzer intentionally covers a bounded structural subset: types, object properties and `required`, enums, numeric and size bounds, and `additionalProperties`. It emits diagnostics for unsupported keywords, external or unresolved references, and constructs whose compatibility it cannot determine. It does not claim full JSON Schema standards coverage. Parsing is bounded by input size, nesting depth, and node count. Only safe local JSON Pointer references are eligible for resolution.

Run `cargo run --manifest-path projects/json-schema-compat-analyzer/Cargo.toml -- OLD_SCHEMA.json NEW_SCHEMA.json`. Use `-` for either input path to read standard input. Output is deterministic JSON. Invalid input or CLI usage exits with status 2.

Run checks with `cargo test --manifest-path projects/json-schema-compat-analyzer/Cargo.toml` and `cargo clippy --manifest-path projects/json-schema-compat-analyzer/Cargo.toml --all-targets -- -D warnings`.
