# OpenAPI Authorization Coverage Auditor

An offline, bounded analyzer for OpenAPI 3.x authorization declarations. The accepted serialization is JSON (which is also valid YAML syntax); this keeps parsing deterministic without requiring network access or a YAML dependency. It audits path-item references, security scheme references, global defaults and operation-level overrides. External references and unsupported reference targets are rejected.

The output reports effective policy (`undeclared`, `anonymous`, or named security alternatives), source line and column, and actionable findings. A comparison reports operations whose policy changed to anonymous or undeclared.

```sh
cargo test --manifest-path projects/openapi-auth-coverage-auditor/Cargo.toml --offline
cargo clippy --manifest-path projects/openapi-auth-coverage-auditor/Cargo.toml --offline --all-targets -- -D warnings
cargo run --manifest-path projects/openapi-auth-coverage-auditor/Cargo.toml --offline -- projects/openapi-auth-coverage-auditor/fixtures/valid.json
cargo run --manifest-path projects/openapi-auth-coverage-auditor/Cargo.toml --offline -- --compare before.json after.json
```

Exit status is 0 for successful audits, including findings, and 2 for input, reference, or CLI errors.
