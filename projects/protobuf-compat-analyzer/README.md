# protobuf-compat-analyzer

A bounded, source-based Protocol Buffers schema evolution analyzer. It compares baseline and candidate schemas directionally and reports stable diagnostic codes with source locations.

## Supported syntax

The parser accepts `syntax = "proto2"` or `syntax = "proto3"`, package declarations, nested and top-level messages/enums, optional/required/repeated scalar or named fields, oneofs, field options in brackets, enum values, reserved names and numeric ranges, and simple option statements. Imports, services, maps, groups, extensions, and custom aggregate options are rejected or outside the supported grammar. Inputs are limited to 4 MiB and 200,000 lexical tokens. Parsing is independent of whitespace and declaration ordering where declarations are semantically order-independent.

The normalized model stores messages and enums by fully qualified name, fields by protobuf number, enum values by name, and reservations as explicit ranges/names. Wire classes follow protobuf's varint, fixed64, length-delimited, and fixed32 encodings. Named types are conservatively treated as length-delimited. The analyzer does not resolve imports or validate named type declarations across files.

## Use

```sh
cargo run -- BASELINE.proto CANDIDATE.proto --format json
cargo run -- BASELINE.proto CANDIDATE.proto --breaking warning --enum-addition-breaks
```

Text output is the default. JSON has a deterministic diagnostic order. Exit status is 0 when no diagnostic meets the configured breaking severity, 1 for incompatibility, and 2 for invalid arguments or input. `--breaking error|warning|info` selects the severity assigned to breaking rules. `--required-addition-breaks` makes added required fields breaking. `--enum-addition-breaks` makes added enum values breaking. Default behavior treats required additions as breaking, matching proto2 presence requirements, and enum additions as warnings.

## Validation

```sh
cargo test --manifest-path Cargo.toml
cargo clippy --manifest-path Cargo.toml --all-targets -- -D warnings
```
