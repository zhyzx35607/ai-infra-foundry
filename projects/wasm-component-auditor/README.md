# wasm-component-auditor

A bounded command-line auditor for WebAssembly Component Model binaries. It uses `wasmparser` validation, limits file input before parsing, limits nested component/module streams and decoded interface names, inventories component imports and exports, then applies deterministic policy checks.

```sh
cargo run --manifest-path projects/wasm-component-auditor/Cargo.toml -- component.wasm --policy policy.json
cargo run --manifest-path projects/wasm-component-auditor/Cargo.toml -- app.wasm --compatibility --component provider.wasm
```

Policy JSON fields are `forbidden_import_prefixes`, `forbidden_imports`, `allowed_imports`, `forbidden_interface_prefixes`, `expected_function_signatures`, `required_imports`, `max_imports`, `max_exports`, and `require_exports`. `expected_function_signatures` maps an imported or exported function name to its exact normalized signature, such as `(value:u32)->u32`. `required_imports` checks for same-name exports in the audited binary and reports unresolved links. Audits print a stable JSON object with `schema_version: 1`, component and core-module interfaces, function signatures, resource handles, and interface shapes. Capability findings exit 3, unresolved-link findings exit 4, other policy findings exit 1, and malformed inputs, I/O failures, or configured resource-limit violations exit 2 with a JSON error object.

With `--compatibility`, the CLI audits the positional input and each additional `--component PATH`, then emits `links` and `unresolved_links` arrays. Imports link to the first same-name export of the same external kind in the supplied component set. Unresolved links exit 4; malformed inputs exit 2. The parser reports typed component-level function signatures and resource type exports, and records external interface shapes. Function signature policy checks use exact equality. Nested named type declarations are represented by validated type references rather than recursively expanded into WIT definitions, so treat the report as a boundary compatibility audit rather than a complete WIT compatibility proof.
