# RPC Schema Evolution and Wire-Risk Analyzer

A protocol-neutral directional schema analyzer implemented with a bounded Protocol Buffers-style input syntax. It models messages, nested messages, enums, scalar and named types, field identifiers, cardinality, oneofs, reserved identifiers, and source locations. The accepted syntax is `syntax`, `package`, `option`, messages, nested messages/enums, fields, `oneof`, `reserved`, and enum values. Imports, services, maps, groups, extensions, and custom aggregate options are rejected. This deliberate subset keeps comparisons deterministic and makes unsupported definitions explicit.

The comparison distinguishes source-level type changes from protobuf wire-class changes. Findings include stable codes, risk category, source locations, and affected direction (`old_reader_new_writer` or `new_reader_old_writer`). The JSON CLI also reports aggregate compatibility in both directions.

```sh
cargo test --manifest-path projects/rpc-schema-evolution/Cargo.toml --offline
cargo clippy --manifest-path projects/rpc-schema-evolution/Cargo.toml --offline --all-targets -- -D warnings
cargo run --manifest-path projects/rpc-schema-evolution/Cargo.toml --offline -- fixtures/compatible/baseline.rpc fixtures/compatible/candidate.rpc --format json
cargo run --manifest-path projects/rpc-schema-evolution/Cargo.toml --offline -- fixtures/breaking/baseline.rpc fixtures/breaking/candidate.rpc --format json
```

Options include `--breaking error|warning|info`, `--required-addition-breaks`, and `--enum-addition-breaks`. Exit status is 0 when no error-severity finding exists, 1 for incompatibility, and 2 for argument, I/O, or schema errors.
