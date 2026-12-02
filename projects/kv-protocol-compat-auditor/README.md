# Key-Value Protocol Compatibility Auditor

Compare versioned JSON descriptions of a key-value service protocol without connecting to a service.

```sh
cargo run --manifest-path projects/kv-protocol-compat-auditor/Cargo.toml -- fixtures/baseline.json fixtures/candidate.json
cargo run --manifest-path projects/kv-protocol-compat-auditor/Cargo.toml -- --fail-on warning fixtures/baseline.json fixtures/candidate.json
cargo test --manifest-path projects/kv-protocol-compat-auditor/Cargo.toml --offline
cargo clippy --manifest-path projects/kv-protocol-compat-auditor/Cargo.toml --offline -- -D warnings
```

Input has a positive `version` and an `operations` object. Each operation may contain `request`, `response`, and named `errors`, each with a `fields` object. A field has a `type` of `string`, `bytes`, `bool`, `int`, `uint`, `float`, `object`, `array`, or `enum`; `required` defaults to false and `default` is optional. Enum types use `{ "kind": "enum", "values": ["...", "..."] }`. Inputs are limited to 1 MiB, 256 operations, 128 fields per message, and 256 enum values or error variants.

The JSON report contains sorted findings with operation, direction, severity, code, and evidence. Directions describe which generation of client or server is deployed: `old_client_new_server`, `new_client_old_server`, `old_server_new_client`, and `new_server_old_client`. Optional request-field additions are compatible with old clients. Required request additions, removed fields, type changes, enum evolution, and incompatible error-variant evolution are reported directionally. Changed defaults are warnings. Exit code 0 means no finding at or above the selected threshold, 1 means compatibility threshold failure, and 2 means invalid invocation or schema.
