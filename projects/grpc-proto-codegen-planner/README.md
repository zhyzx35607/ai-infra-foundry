# gRPC Protobuf Codegen Planner

Reads a bounded binary `FileDescriptorSet`, resolves file imports and message, enum, and service method references, and emits a deterministic JSON graph. Import edges point from a prerequisite file to the file that imports it through `dependents`; rebuild impact follows those edges transitively. Cycles and source-qualified unresolved-reference diagnostics are included.

```sh
cargo run --offline --manifest-path projects/grpc-proto-codegen-planner/Cargo.toml -- --input descriptor-set.pb --changed common.proto
cargo run --offline --manifest-path projects/grpc-proto-codegen-planner/Cargo.toml < descriptor-set.pb
cargo test --offline --manifest-path projects/grpc-proto-codegen-planner/Cargo.toml
cargo clippy --offline --manifest-path projects/grpc-proto-codegen-planner/Cargo.toml --all-targets -- -D warnings
```

Input is capped at 32 MiB, files at 100,000, and declarations at 500,000. Use repeatable `--changed FILE` options to include a rebuild plan. Unknown changed files, malformed/truncated sets, and resource-limit errors exit with status 2. Output ordering is lexical and stable.
