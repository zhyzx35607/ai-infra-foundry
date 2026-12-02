# WASM Component Interface Linker

A deterministic static checker for a deliberately bounded component interface DSL. It does not instantiate components or parse general WIT.

Each component is declared as `component NAME { ... }`. Declarations are `import NAME func(TYPE,...)->(TYPE,...);`, `export NAME func(TYPE,...)->(TYPE,...);`, or the resource forms `import NAME resource RESOURCE_TYPE;` and `export NAME resource RESOURCE_TYPE;`. A component closes with `}`. Types are `bool`, signed/unsigned integers through 64 bits, `f32`, `f64`, `string`, and `char`. `#` starts a line comment. Function imports match exports by name and exact parameter/result types; resources match by exact resource type. Exactly one compatible provider must exist.

Limits: 1 MiB input, 10,000 nonblank declarations, and 64 nested component scopes (the grammar currently permits only one scope). Output is canonical JSON with sorted links and a lexicographically stable topological instantiation order. Diagnostics are JSON and include unresolved imports, type mismatches, ambiguous providers, and dependency cycles.

Pass one or more interface files; component names must be unique across all files. Imports resolve against exports from any other component in the combined input. For example: `cargo run --manifest-path projects/wasm-component-linker/Cargo.toml -- app.wcl library.wcl`. Mismatch diagnostics identify the first differing parameter, result, resource, or declaration kind.
