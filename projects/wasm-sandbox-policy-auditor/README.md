# WebAssembly Sandbox Policy Auditor

`wasm-sandbox-audit` reads a WebAssembly core module with bounded input, entry, and name limits, validates its binary structure, and checks imports, memory/table declarations, and declared proposal metadata against a JSON policy. Findings are stable JSON records sorted by byte offset, rule ID, and subject. Policy violations exit 1, malformed inputs or policy files exit 2, and a clean audit exits 0.

Policy fields are `allow_imports` (exact `module::name` strings; required for every import), `forbidden_capabilities` (`filesystem`, `network`, `random`, `clock`, `process`, or `unknown`), `max_memory_pages`, `max_table_elements`, and `forbidden_features`. Unknown policy fields and duplicate/empty list values are rejected. Module and policy reads are capped before parsing.

```sh
cargo run --manifest-path projects/wasm-sandbox-policy-auditor/Cargo.toml -- module.wasm --policy projects/wasm-sandbox-policy-auditor/fixtures/policy.json
```
