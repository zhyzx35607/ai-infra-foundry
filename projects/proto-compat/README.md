# proto-compat

A standalone directional snapshot analyzer for Protocol Buffers. It parses `proto2` and `proto3` source and emits stable, source-located compatibility diagnostics.

## Bounded syntax

The parser accepts syntax and package declarations, messages (including nested messages and enums), scalar or named fields, `optional`, `required`, and `repeated` labels, oneofs, enum values, reserved number ranges and names, and simple option statements. Field options are skipped as bracketed expressions. Imports, services, maps, groups, extensions, and aggregate/custom option expressions are outside the supported subset. Input is rejected on unsupported top-level syntax rather than silently ignored.

## Commands

```sh
cargo build --locked
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo run --locked -- fixtures/compatible/baseline.proto fixtures/compatible/candidate.proto --format json
cargo run --locked -- fixtures/breaking/baseline.proto fixtures/breaking/candidate.proto --format json
```

Text is the default format. JSON output has a deterministic diagnostic array ordered by code, message, and source locations. The CLI exits 0 when no diagnostic has the configured breaking severity, 1 when incompatible, and 2 for input or parser errors. `--breaking error|warning|info` controls the severity assigned to breaking rules. Required-field additions are breaking for proto2 and can be enabled explicitly with `--required-addition-breaks`. Enum additions are warnings by default and can be made breaking with `--enum-addition-breaks`.

Diagnostics include stable codes, explanations, and baseline/candidate source positions. The comparison models field-number reuse, field renumbering, wire-class changes, cardinality and oneof evolution, required additions, enum number/name evolution, and reserved-number/name conflicts.
