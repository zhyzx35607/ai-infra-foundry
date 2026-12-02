# WASM Component Execution Harness

A standalone JSON-in/JSON-out WebAssembly Component Model runner. The component must export `run: func(input: string) -> string`, with JSON encoded in both strings. The harness applies Wasmtime fuel metering, a linear-memory limiter, an input byte cap, and an epoch-interruption deadline. The result is a stable JSON outcome with configured bounds and bounded host-call records.

Components may import `host.call: func(capability: string, metadata: string) -> string`. The call is allowed only when its capability appears in the configuration. Metadata is parsed as JSON when possible. Calls and metadata are count- and byte-bounded, and denied calls produce `capability_rejected`. Guest traps, fuel exhaustion, memory-limit failures, and deadline interruption are returned as distinct outcome kinds.

```sh
cargo run --manifest-path projects/wasm-component-execution-harness/Cargo.toml -- \
  --component plugin.wasm --input-file fixture.json --config config.json
```

Configuration example (`config.example.json`):

```json
{
  "limits": {
    "fuel": 1000000,
    "memory_bytes": 67108864,
    "input_bytes": 1048576,
    "deadline_ms": 5000,
    "max_host_calls": 128,
    "max_metadata_bytes": 4096
  },
  "capabilities": ["clock.read"]
}
```

Use `--fuel`, `--memory`, `--input-limit`, and `--timeout-ms` to override individual limits. A config may include only the limits it overrides; omitted fields use defaults. The process prints one JSON object. Input/configuration errors exit 2; component execution outcomes are represented by `outcome` in the JSON. Run the harness checks with:

```sh
cargo test --locked --manifest-path projects/wasm-component-execution-harness/Cargo.toml
cargo clippy --locked --manifest-path projects/wasm-component-execution-harness/Cargo.toml --all-targets -- -D warnings
```
