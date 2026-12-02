# gRPC contract auditor

Compare compiled Protocol Buffers `FileDescriptorSet` snapshots without a running server. The loader accepts at most 64 MiB, 10,000 files, 100,000 indexed symbols, and 128 nested message levels. Malformed or truncated descriptor input exits with status 2.

## Build and verify

```sh
cargo test --manifest-path projects/grpc-contract-auditor/Cargo.toml
cargo clippy --manifest-path projects/grpc-contract-auditor/Cargo.toml --all-targets -- -D warnings
```

Create descriptor sets with `protoc --descriptor_set_out=api.desc --include_imports api.proto`, then compare them:

```sh
cargo run --manifest-path projects/grpc-contract-auditor/Cargo.toml -- old.desc new.desc
cargo run --manifest-path projects/grpc-contract-auditor/Cargo.toml -- old.desc new.desc --breaking warning --behavioral error
```

The CLI emits deterministic JSON. It exits 0 when no finding has error severity, 1 when at least one finding has error severity, and 2 for argument, file, or descriptor errors. `--breaking` sets severity for wire/API-breaking changes. `--behavioral` controls lower-confidence source and behavior risks. Both accept `error`, `warning`, or `info`.

Findings cover removed or renumbered fields, wire and type changes, field names/cardinality, enum evolution, message and service removal or moves, package moves, and RPC method signatures including streaming mode. Each finding includes a stable symbol path and remediation guidance. Additive fields and symbols are informational. Added enum values are behavioral warnings because older clients may not recognize them.

Checked-in `.desc` fixtures under `fixtures/compatible` and `fixtures/breaking` exercise compatible and incompatible descriptor comparisons.
