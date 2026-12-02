# Protobuf Wire Compatibility Analyzer

Compare two JSON descriptor snapshots without compiling generated application code.

```sh
cargo run --manifest-path projects/protobuf-wire-compat/Cargo.toml -- compare baseline.json --candidate candidate.json
```

The descriptor is a JSON object with a `package`, `messages`, and optional `enums`. Each message has a `name`, optional `fields`, and optional `reserved_ranges`, expressed as inclusive `[first, last]` field-number pairs. Each field has `name`, `number`, `wire_type` (`varint`, `fixed64`, `length_delimited`, or `fixed32`), `cardinality` (`singular`, `optional`, `repeated`, or `required`), and optional `oneof` string. Enums map value names to integer numbers. Findings are sorted and emitted as JSON with `category` (`wire`, `source`, or `behavioral`), `severity`, actionable `path`, stable `code`, and message.
