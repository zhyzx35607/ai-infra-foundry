# Parquet scan planner

This crate estimates row-group pruning from metadata only. It does not read column payloads. A group is pruned only when exact statistics prove that its predicate cannot match. Missing, inexact, or type-incompatible evidence keeps the group and marks its bytes uncertain.

Run the JSON CLI with a request on standard input.

```sh
printf '%s\n' '{"mode":"plan","predicate":{"op":"eq","column":"x","value":{"type":"int","value":8}},"row_groups":[]}' | cargo run --manifest-path projects/parquet-scan-planner/Cargo.toml
```

Scalars use tagged JSON objects such as `{"type":"int","value":8}` and `{"type":"string","value":"west"}`. Column statistics accept `null_count`, `row_count`, optional `min` and `max`, and `exact` (default `true`). Row counts make all-null detection sound. Predicates support `eq`, `lt`, `lte`, `gt`, `gte`, `and`, `is_null`, and `is_not_null`.

For a deterministic synthetic workload sweep, send `{"mode":"sweep","seed":42,"groups":100}`. The response reports total, scanned, and skipped bytes and the skipped-byte ratio.
