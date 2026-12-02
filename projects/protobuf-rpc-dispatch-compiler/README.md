# protobuf-rpc-dispatch-compiler

A bounded, dependency-light compiler for protobuf `FileDescriptorSet` wire data. It resolves RPC method message names and streaming flags, emits deterministically sorted JSON, and includes diagnostics for duplicate symbols/paths and unresolved message references. Unknown fields are skipped for forward compatibility; malformed wire data and configured resource overages are errors.

```sh
cargo run --manifest-path projects/protobuf-rpc-dispatch-compiler/Cargo.toml -- \
  --input projects/protobuf-rpc-dispatch-compiler/tests/fixtures/minimal.pb
```

Use `--output FILE` to write JSON, or configure `--max-bytes`, `--max-files`, `--max-services`, `--max-methods`, `--max-messages`, and `--max-depth`. The default limits are conservative and can be tightened for untrusted input.
