# protobuf-compat

`protobuf-compat` compares compiled Protocol Buffers `FileDescriptorSet` files. It decodes descriptors directly, requires no `protoc` at runtime, and emits deterministic diagnostics with schema paths and stable codes.

## Build and check

```sh
cargo test --locked --offline
cargo clippy --locked --offline --all-targets -- -D warnings
```

## Use

```sh
protoc --include_imports --descriptor_set_out=baseline.pb baseline.proto
protoc --include_imports --descriptor_set_out=candidate.pb candidate.proto
protobuf-compat baseline.pb candidate.pb --policy wire --format json
```

Policies are `wire` (default), `source`, and `strict`. Wire breaks and all schema removals are errors. Safe scalar changes within a wire class and additive fields or enum values are warnings in strict mode and accepted in wire/source modes. JSON includes `compatible` and a path-sorted diagnostics list; exit status is 0 for compatible input, 1 for incompatibility, and 2 for invalid arguments or descriptor data.

The normalized model includes nested messages and enums, field numbers/types/labels, oneofs, reservations, services and method signatures. The current comparison focuses on evolution of entities present in the baseline; new messages, enums, services and methods are additive.
