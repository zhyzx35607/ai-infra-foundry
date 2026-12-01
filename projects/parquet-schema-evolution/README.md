# parquet-schema-evolution

An offline, directional schema compatibility analyzer for versioned columnar data. It reports deterministic findings with a source path, severity, stable code, and remediation category. A report describes whether data written with the older schema can be consumed under the newer schema's assumptions; it does not claim bidirectional compatibility.

## Schema input

Each file is a JSON object with a nonempty `version` and root `fields`. Fields have a `name`, optional positive globally unique `id`, `nullable` (default `false`), optional `logical_type`, optional typed JSON `default`, and a `type`. Types use the tagged forms below:

```json
{
  "version": "v1",
  "fields": [{
    "name": "event", "id": 1,
    "type": {"kind": "struct", "fields": [
      {"name": "count", "id": 2, "type": {"kind": "primitive", "name": "int32"}},
      {"name": "tags", "type": {"kind": "list", "element": {
        "name": "item", "nullable": true, "type": {"kind": "primitive", "name": "string"}
      }}}
    ]}
  }]
}
```

Primitive names are `boolean`, signed/unsigned 8/16/32/64-bit integers, `float32`, `float64`, `string`, and `binary`. Structs, lists, and maps recursively contain fields. IDs are unique across the whole schema. A schema is limited to 4 MiB, 100,000 fields, and 64 nested levels. Matrix mode accepts at most 32 schemas with unique version labels. Defaults must match the declared primitive JSON type and integer width. Struct defaults may omit fields that are nullable or have their own defaults.

## Compatibility rules

Fields match by ID if either side uses IDs; otherwise they match by sibling name. Reuse of an ID at a different path is breaking. Removing a field is breaking; adding a nullable field is informational and safe. Adding a required field without a default is breaking; a typed default is considered materialized for old rows. Nullable-to-required is breaking without a default and a warning with a default, because existing nulls may still violate readers. Required-to-nullable is informational. Numeric widening is limited to same-sign integer width increases and `float32` to `float64`; narrowing, signedness changes, collection shape changes, and logical annotation changes are breaking. A logical annotation is compared independently of its physical type.

Findings are sorted by path, code, and message. Exit status is 0 when all comparisons are compatible, 1 when any finding is breaking, and 2 for invalid arguments or input.

## CLI and checks

```sh
cargo run --offline -- compare fixtures/v1.json fixtures/v2.json
cargo run --offline -- matrix fixtures/v1.json fixtures/v2.json fixtures/v3.json
cargo test --offline
cargo fmt -- --check
cargo clippy --offline --all-targets -- -D warnings
```

`matrix` sorts schemas by version label and emits every older-to-newer pair, with `versions` and a deterministic `comparisons` array.
