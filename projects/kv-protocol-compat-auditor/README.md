# Key-Value Protocol Compatibility Auditor

Compare bounded JSON descriptions of a key-value service protocol without connecting to a service. The parser limits input to 1 MiB, 256 operations, 128 fields per message, 256 enum values/error variants, and 16 nested array item types. Unknown keys are rejected. `unknown_fields` is receiver behavior and defaults to `ignore`.

The input has a positive `version`, an optional `unknown_fields` value (`ignore` or `reject`), and an `operations` object. Each operation may contain `request`, `response`, and named `errors`; each message contains a `fields` object. A field has a `type`, optional `required` boolean, and optional non-null `default`. Supported scalar types are `string`, `bytes`, `bool`, `int`, `uint`, `float`, and `object`; arrays use `{ "kind": "array", "items": ... }`, and enums use `{ "kind": "enum", "values": ["..."] }`. Array item types may nest. Defaults are checked against their type; enum defaults must name a declared value. Null defaults and nullable types are not supported.

The auditor treats enum values and error variants as closed sets. A producer's enum/error values must all be accepted by its consumer. Field types must match exactly apart from enum subset checks; no numeric coercions are assumed. Optional fields can be added compatibly when unknown fields are ignored. A receiver with `unknown_fields: "reject"` makes a producer field missing from its schema incompatible. A required receiver field is incompatible with a producer that can omit it. Changed defaults produce warnings in each affected direction because omitted values can be interpreted differently.

Directions identify the payload producer and consumer: `old_client_to_new_server`, `new_client_to_old_server`, `old_server_to_new_client`, and `new_server_to_old_client`. The deterministic JSON report includes baseline/candidate versions and sorted findings with operation, direction, severity, code, and evidence. Exit code 0 means no finding at or above the selected threshold, 1 means a compatibility threshold failure, and 2 means invalid invocation or schema. By default only breaking findings fail; `--fail-on warning` also fails on behavior warnings.

```sh
cargo test --manifest-path projects/kv-protocol-compat-auditor/Cargo.toml --offline
cargo clippy --manifest-path projects/kv-protocol-compat-auditor/Cargo.toml --offline --all-targets -- -D warnings
cargo run --manifest-path projects/kv-protocol-compat-auditor/Cargo.toml --offline -- projects/kv-protocol-compat-auditor/fixtures/baseline.json projects/kv-protocol-compat-auditor/fixtures/candidate.json
cargo run --manifest-path projects/kv-protocol-compat-auditor/Cargo.toml --offline -- --fail-on warning projects/kv-protocol-compat-auditor/fixtures/baseline.json projects/kv-protocol-compat-auditor/fixtures/candidate.json
```
