# Tool Schema Compiler

This crate compiles a constrained JSON Schema subset into a reusable validation plan. It is independent of agent frameworks and accepts JSON values through its library API or CLI.

Supported keywords are `type`, `properties`, `required`, `additionalProperties`, `items`, `enum`, `minimum`, `maximum`, `exclusiveMinimum`, `exclusiveMaximum`, `minLength`, `maxLength`, `pattern`, `minItems`, `maxItems`, `$defs`, `definitions`, and local `$ref` references to those definitions. Supported types are object, array, string, integer, number, boolean, and null. Unknown keywords fail compilation with a machine-readable diagnostic. `exclusiveMinimum` and `exclusiveMaximum` accept numeric bounds.

```text
tool-schema compile schema.json
tool-schema validate schema.json arguments.json
```

Compilation failures exit with status 2. Validation failures exit with status 1 and print a JSON array of diagnostics with stable RFC 6901 JSON pointers. Successful validation exits with status 0 and prints an empty array.

Run the tests and lint checks with `cargo test --locked` and `cargo clippy --locked --all-targets -- -D warnings`. Run the relative benchmark with `cargo bench --bench validation`.
