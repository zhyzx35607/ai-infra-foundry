# Protobuf Wire Compatibility Auditor

Compares binary `FileDescriptorSet` files emitted by `protoc --descriptor_set_out`.
The parser enforces a 16 MiB input cap, validates protobuf framing and field
numbers, bounds reserved range expansion, and emits sorted JSON findings.

```sh
protoc --include_imports --descriptor_set_out=baseline.pb baseline.proto
protoc --include_imports --descriptor_set_out=candidate.pb candidate.proto
cargo run --offline -- baseline.pb candidate.pb --pretty --fail-on-breaking
```

Exit status is 0 for a completed comparison, 2 when `--fail-on-breaking` finds
breaking changes, and 1 for invalid input or usage. Findings include stable
codes, severity, schema path, before/after values, and remediation context.
The auditor handles message fields, nested messages/enums, services and RPC
signatures, numeric/name reservations, required-field hazards, and enum changes.
