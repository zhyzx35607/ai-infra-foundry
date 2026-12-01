# wasm-capability-runtime

A small Wasmtime Component Model host for JSON-in/JSON-out tool components.
Components export `run: func(input: string) -> string`; both strings contain JSON. The host enables WASI Preview 2 with an empty default capability set, optional explicit filesystem preopens and environment variables, fuel metering, linear-memory limits, and epoch-based wall-clock interruption. Requests are validated as JSON before module loading. Errors are structured JSON with `kind` values including `fuel_exhausted`, `memory_limit`, `timeout`, `trap`, `invalid_input`, and `capability_denied`.

No socket interfaces are linked. Since this host has no mediated network transport, any non-empty network grant fails with a structured capability denial. Filesystem grants must point to host directories and absolute guest paths. The default manifest exposes no filesystem or environment capabilities.

## Usage

```sh
cargo run --manifest-path projects/wasm-capability-runtime/Cargo.toml -- \
  --component examples/echo.wasm --input '{"text":"hello"}'
```

Manifest example:

```json
{
  "filesystem": [{"guest_path":"/data", "host_path":"./data", "writable":false}],
  "environment": {"TOOL_MODE":"safe"},
  "network": []
}
```

Install the component builder and target, then build and invoke the runnable ABI example. The example accepts any JSON value and returns it under `echo`:

```sh
cargo install cargo-component
rustup target add wasm32-wasip2
cargo component build --manifest-path projects/wasm-capability-runtime/examples/abi/Cargo.toml --release
cargo run --manifest-path projects/wasm-capability-runtime/Cargo.toml -- \
  --component projects/wasm-capability-runtime/examples/abi/target/wasm32-wasip2/release/wasm_capability_runtime_abi_example.wasm \
  --input '{"text":"hello"}'
```

The component exports `run(string) -> string` and returns `{"echo":{"text":"hello"}}`. Resource and execution failures are emitted as `{"error":{"kind":"..."}}` JSON on stdout with a nonzero exit code.
