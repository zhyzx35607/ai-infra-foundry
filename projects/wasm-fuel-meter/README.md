# wasm-fuel-meter

`wasm-fuel-meter` statically parses WebAssembly core modules and emits deterministic fuel reports without executing modules. It bounds module size, vectors, names, and function bodies, and reports malformed input with the relevant byte offset.

Run it with a versioned cost profile:

```sh
cargo run --manifest-path projects/wasm-fuel-meter/Cargo.toml -- projects/wasm-fuel-meter/fixtures/normal.wasm --profile projects/wasm-fuel-meter/cost-profile.v1.json
cargo run --manifest-path projects/wasm-fuel-meter/Cargo.toml -- projects/wasm-fuel-meter/fixtures/normal.wasm --profile projects/wasm-fuel-meter/cost-profile.v1.json --human
```

The profile schema is shown in `cost-profile.v1.json`. `instruction_costs` maps decimal or `0x` opcode strings to costs. `host_import_costs` maps `module.name` to an explicit call charge. Unconfigured imports have zero host charge. JSON output is the default and uses stable field ordering and sorted uncertainty entries. `--fuel N` sets the budget.

Each function reports its local instruction cost, direct host-call charges, total local cost, and reachable cost. The module cost sums each defined function once. Reachable cost recursively includes direct callees. Recursion is cut at the active call-stack cycle and reported as uncertainty. Indirect calls and table dispatch are reported as uncertain because their targets and repetition counts cannot be inferred statically. These figures are estimates, not runtime upper bounds. Loop bodies are counted once, so workloads with repeated loops can exceed the estimate.

SIMD and atomic opcodes and unsupported encodings are rejected with an offset-bearing diagnostic. Tests cover deterministic reporting, resource/import handling, malformed input, and limits.
