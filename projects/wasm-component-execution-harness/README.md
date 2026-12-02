# WASM Component Execution Harness

A standalone JSON-in/JSON-out WebAssembly Component Model runner. The component must export `run: func(input: string) -> string`, with JSON encoded in both strings. The harness applies Wasmtime fuel metering, a linear-memory limiter, an input byte cap, and an epoch-interruption deadline. The result is a stable JSON outcome with configured bounds and bounded host-call records.

Components may import `host.call: func(capability: string, metadata: string) -> string`. The call is allowed only when its capability appears in the configuration. Metadata is parsed as JSON when possible. Calls and metadata are count- and byte-bounded, and denied calls produce `capability_rejected`.

```sh
cargo run --manifest-path projects/wasm-component-execution-harness/Cargo.toml -- \
  --component plugin.wasm --input-file fixture.json --config config.json
```

Configuration example:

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

Use `--fuel`, `--memory`, `--input-limit`, and `--timeout-ms` to override individual limits. The process prints one JSON object. Input/configuration errors exit 2. Guest outcomes are represented by `outcome` in the JSON.
