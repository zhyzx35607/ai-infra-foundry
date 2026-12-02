# WebAssembly Component Interface Link Planner

An offline linker planner for a bounded interface manifest. It reads JSON only and never executes guest code. Schema version 1 supports unique component names, named interfaces and functions, and function signatures with up to 64 parameters and 16 results from bool, integer, float, and string value types. Names are limited to 128 ASCII characters.

```sh
cargo run --manifest-path projects/wasm-component-link-planner/Cargo.toml -- projects/wasm-component-link-planner/tests/fixtures/multi.json
cargo test --manifest-path projects/wasm-component-link-planner/Cargo.toml
cargo clippy --manifest-path projects/wasm-component-link-planner/Cargo.toml --all-targets -- -D warnings
```

Bindings require exact interface, function name, and signature equality. Multiple distinct providers are reported as ambiguous; missing and incompatible bindings are returned as diagnostics. The process exits 0 for a complete plan, 3 for unresolved diagnostics, and 2 for invalid input or dependency cycles. Output is deterministic JSON with resolved bindings, unresolved symbols, and a dependency order.
