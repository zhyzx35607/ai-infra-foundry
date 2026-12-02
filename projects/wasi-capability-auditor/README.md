# wasi-capability-auditor

A bounded static auditor for WebAssembly **core modules**. It inventories function and non-function imports, maps recognized WASI Preview 1 and Preview 2 import namespaces to filesystem, clock, process, network, and random capabilities, and emits deterministic JSON policy findings.

```sh
cargo run --manifest-path projects/wasi-capability-auditor/Cargo.toml -- module.wasm --policy policy.json
```

Policy JSON accepts `allow_imports` (exact `module::name` strings; omitted or empty permits all imports) and `deny_capabilities` (capability names such as `filesystem`, `network`, `clock`, `process`, or `random`). A nonempty allowlist also reports unused grants. Unknown WASI functions are reported as unknown and non-function imports are unsupported; neither is silently treated as safe. Malformed input and configured limit violations return a JSON error and exit 2; policy findings exit 1.

Input defaults to a 16 MiB cap, 100,000 imports, and 4 KiB per decoded import name. Use `--max-bytes`, `--max-imports`, and `--max-name-bytes` to lower or raise these limits. Parsing uses `wasmparser` and never executes module code.
