# WebAssembly Snapshot Compatibility Inspector

This standalone Rust CLI compares a captured snapshot manifest (first argument) with the runtime configuration available for restoration (second argument). It checks module content identity, engine and runtime ABI, required features, imports, memory layout and capacity, and snapshot format version. A changed engine version, extra target feature, renamed module, or safely adjustable memory size/capacity is reported as configuration drift. Different module bytes, engine, ABI, imports, addressing/sharing model, incompatible snapshot version, missing required features, or insufficient target memory capacity are hard incompatibilities.

Manifest JSON has `schema_version` (currently 1), `module` (`sha256`, `name`), `runtime` (`engine`, `engine_version`, `abi`, sorted unique `features`), sorted unique `imports` (`module`, `name`, `kind`, `abi`), `memory` (`pages`, `maximum_pages`, `shared`, `memory64`), and `snapshot_version`. Unknown fields are rejected. Each input defaults to a 1 MiB maximum; `--max-bytes` adjusts that limit. Exit codes are 0 for compatible (including safe drift), 1 for drift with `--strict`, 2 for parse/I/O/limit/validation failures, and 3 for hard incompatibility. Output is deterministic JSON with rule identifiers and field-level evidence.

```sh
cargo run --manifest-path projects/wasm-snapshot-compat-inspector/Cargo.toml -- projects/wasm-snapshot-compat-inspector/fixtures/compatible.json projects/wasm-snapshot-compat-inspector/fixtures/compatible.json
```
