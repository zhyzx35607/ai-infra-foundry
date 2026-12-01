# wasm-component-auditor

A bounded command-line auditor for WebAssembly Component Model binaries. It uses `wasmparser` validation, limits file input before parsing, limits nested component/module streams and decoded interface names, inventories component imports and exports, then applies deterministic policy checks.

```sh
cargo run --manifest-path projects/wasm-component-auditor/Cargo.toml -- component.wasm --policy policy.json
```

Policy JSON fields are `forbidden_import_prefixes`, `max_imports`, `max_exports`, and `require_exports`. Successful audits print one stable JSON object. Policy violations exit 1; malformed inputs, I/O failures, and configured resource-limit violations exit 2 and print a JSON error object.

The parser reports component-level import/export names and external kinds. `wasmparser` validates binary structure and component type rules; this initial inventory does not resolve canonical ABI function signatures or recursively expand named interface/type declarations. Treat the report as a boundary inventory rather than a complete WIT compatibility proof.
