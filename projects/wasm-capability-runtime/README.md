# wasm-capability-runtime

A small Wasmtime Component Model host for JSON-in/JSON-out tool components.
Components export `run: func(input: string) -> string`; both strings contain JSON. The host enables WASI Preview 2 with an empty default capability set, optional explicit filesystem preopens and environment variables, fuel metering, linear-memory limits, and epoch-based wall-clock interruption.

Network grants are represented in the manifest for policy compatibility, but no socket interfaces are linked. This keeps networking denied until a caller provides a mediated transport.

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

Resource and execution failures are emitted as `{"error":{"kind":"..."}}` JSON on stdout with a nonzero exit code. Build a component from WAT using a Wasmtime-capable toolchain; the example ABI source is in `examples/abi.wat`.
