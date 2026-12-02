# JSON Schema Evolution Analyzer

This crate compares two JSON Schema documents and reports whether the new schema remains compatible in both directions. Backward compatibility means data emitted under the new schema remains accepted by old consumers; forward compatibility means old data remains accepted by new consumers. Diagnostics include severity, direction, an instance JSON Pointer, a schema JSON Pointer, and a concrete remediation.

The bounded subset supports `type` (including type arrays), `properties`, `required`, `additionalProperties`, `items`, `enum`, numeric bounds, string/item/property count bounds, and local JSON Pointer `$ref` references. External references, cycles, combinator schemas, pattern constraints, and boolean schemas are explicitly unsupported. Input is limited to 1 MiB, 50,000 parsed/resolved nodes, and 64 levels of nesting/reference expansion.

Run `cargo run --manifest-path projects/json-schema-evolution/Cargo.toml -- OLD.json NEW.json`. It prints deterministic JSON and exits 1 when either direction is breaking, or 2 for invalid input or CLI errors. A fixture manifest can be checked with `cargo run --manifest-path projects/json-schema-evolution/Cargo.toml -- --fixtures projects/json-schema-evolution/fixtures/classifications.json`; each case declares its expected backward and forward classification.
