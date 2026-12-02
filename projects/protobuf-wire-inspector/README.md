# Protobuf Wire Inspector

Decode Protocol Buffers payloads without generated application code. The inspector reports field numbers, wire types, decoded scalar values, and half-open byte ranges. Recursive mode walks length-delimited payloads as candidate messages and retains absolute offsets into the original payload.

```sh
cargo run --manifest-path projects/protobuf-wire-inspector/Cargo.toml -- < payload.bin
printf '0801' | cargo run --manifest-path projects/protobuf-wire-inspector/Cargo.toml -- --hex
printf '0a0408011002' | cargo run --manifest-path projects/protobuf-wire-inspector/Cargo.toml -- --hex --recursive
cargo run --manifest-path projects/protobuf-wire-inspector/Cargo.toml -- fixtures
cargo run --manifest-path projects/protobuf-wire-inspector/Cargo.toml -- diff old.json new.json
```

Options include `--hex`, `--recursive`, `--schema descriptor.json`, `--max-bytes N`, `--max-depth N`, `--max-fields N`, and `--max-payload N`. Descriptors are JSON objects with a `fields` array. Each field has `number`, `name`, `wire_type`, and optional boolean `required`. Schema comparison reports field-number reuse, moved field numbers, wire-type changes, and removed required fields. The `fixtures` command emits deterministic valid and adversarial payloads as JSON hex.

Default limits are 16 MiB input, 64 nesting levels, 1,000,000 fields, and 8 MiB per length-delimited payload. Resource-limit errors have distinct kinds from malformed-input errors. Recursive parsing is schema-optional and therefore treats length-delimited values as candidate nested messages. Unknown fields are preserved and decoded by their wire type.
