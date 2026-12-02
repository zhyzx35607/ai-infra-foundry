# semantic-config-diff

A small schema-aware configuration validator, semantic diff tool, and migration planner. Schema and configuration files use JSON. Schema fields support `string`, `integer`, `number`, `boolean`, `object`, and `array`, with optional `required`, `default`, `enum_values`, `minimum`, and `maximum` properties.

Example schema:

```json
{"version":"v1","fields":{"retries":{"type":"integer","required":true,"default":3,"minimum":0,"maximum":10},"mode":{"type":"string","enum_values":["safe","fast"]}}}
```

Run `cargo run --manifest-path projects/semantic-config-diff/Cargo.toml -- validate --schema schema.json --config config.json`, `diff --schema schema.json --before old.json --after new.json`, or `plan --from-schema old-schema.json --to-schema new-schema.json`. Use `-` as a file path to read JSON from standard input. Each input is bounded to one mebibyte. Object key order and JSON formatting do not affect comparisons. Missing fields with defaults compare by their effective values and are distinguished with `default_only` when explicit configuration provenance changes.

Migration plans are ordered by field path and include an audit reason per operation. Existing fields cannot be removed or converted except integer-to-number promotion; new required fields without defaults are rejected.
