# wasm-capability-runtime

A bounded Wasmtime Component Model host for JSON-in/JSON-out components. Components export `run: func(input: string) -> string`, with JSON encoded in both strings. The host meters fuel, bounds linear memory and individual mediated calls, and interrupts execution at a wall-clock deadline. Errors are emitted as structured JSON.

The default manifest grants no filesystem, host wall-clock, environment, or key-value access. Filesystem access is exposed only through explicit WASI directory preopens. When `clock` is false, WASI wall-clock imports return the fixed epoch. Monotonic clock access remains available to WASI components for timers and does not expose host wall-clock time. The default WASI context has no network permissions, and non-empty network policy grants are rejected.

Embedders can use `HostCallAuthorizer` to authorize mediated filesystem, clock, and key-value requests. Each request appends a `DecisionRecord` containing its sequence number, operation, allow/deny outcome, and reason. Filesystem paths must be normalized absolute guest paths beneath a grant. Read and write sizes are bounded by `Limits::max_call_bytes`. Writes require a writable grant. Key-value namespaces have explicit per-value limits. Both keys and values are bounded by `Limits::max_call_bytes`.

## Component invocation

```sh
cargo run --manifest-path projects/wasm-capability-runtime/Cargo.toml -- \
  --component examples/echo.wasm --input '{"text":"hello"}'
```

Manifest example:

```json
{
  "filesystem": [{"guest_path":"/data", "host_path":"./data", "writable":false}],
  "environment": {"TOOL_MODE":"safe"},
  "network": [],
  "clock": false,
  "key_value": {"settings":{"max_value_bytes":1024}}
}
```

`--inspect-manifest PATH` prints the normalized policy. `--fixture PATH --manifest PATH` executes a JSON list of mediated host calls and emits every authorization decision. The fixture scenarios in `examples/fixtures` can be run with:

```sh
cargo run --manifest-path projects/wasm-capability-runtime/Cargo.toml -- --inspect-manifest projects/wasm-capability-runtime/examples/fixtures/policy.json
cargo run --manifest-path projects/wasm-capability-runtime/Cargo.toml -- --fixture projects/wasm-capability-runtime/examples/fixtures/allowed.json --manifest projects/wasm-capability-runtime/examples/fixtures/policy.json
cargo run --manifest-path projects/wasm-capability-runtime/Cargo.toml -- --fixture projects/wasm-capability-runtime/examples/fixtures/denied.json --manifest projects/wasm-capability-runtime/examples/fixtures/policy.json
cargo run --manifest-path projects/wasm-capability-runtime/Cargo.toml -- --fixture projects/wasm-capability-runtime/examples/fixtures/budget.json --manifest projects/wasm-capability-runtime/examples/fixtures/policy.json --fuel 1
```

The fixture command models calls from an embedding adapter. It consumes one fuel unit for each mediated operation and returns `fuel_exhausted` before processing a call when the budget is empty.

## Runnable component example

Install the component builder and target, then build and invoke the ABI example. The example accepts any JSON value and returns it under `echo`:

```sh
cargo install cargo-component
rustup target add wasm32-wasip2
cargo component build --manifest-path projects/wasm-capability-runtime/examples/abi/Cargo.toml --release
cargo run --manifest-path projects/wasm-capability-runtime/Cargo.toml -- \
  --component projects/wasm-capability-runtime/examples/abi/target/wasm32-wasip2/release/wasm_capability_runtime_abi_example.wasm \
  --input '{"text":"hello"}'
```
