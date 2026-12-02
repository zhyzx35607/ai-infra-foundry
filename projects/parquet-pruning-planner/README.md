# Parquet Pruning Planner

Plans conservative row-group selection from Parquet column statistics. It reads file metadata only and never requests data pages. Missing, malformed, or incompatible statistics produce `unknown` evidence and retain the row group.

The `parquet_pruning_planner` library exposes `Predicate`, `Scalar`, `Report`, `GroupReport`, and `Evidence`. Call `plan_file(path, &predicate, max_metadata_bytes, max_predicate_terms)` to obtain a typed report without invoking the CLI; the executable uses this same API and serializes the report as JSON. Reports include total bytes, estimated selected bytes, estimated bytes avoided, and row-group/file uncertainty flags. Unknown or invalid statistics retain groups and explain why.

```sh
cargo run --manifest-path projects/parquet-pruning-planner/Cargo.toml -- data.parquet --predicate '{"op":"ge","column":"age","value":21}'
```

Predicates support `eq`, `lt`, `le`, `gt`, `ge`, inclusive `between`, `is_null`, `is_not_null`, and recursive `and`. Scalars are JSON numbers, strings, or booleans. JSON manifests supply `file`, `row_groups` containing `row_count`, `scan_bytes`, and per-column `columns` statistics (`min`, `max`, optional `null_count`, and optional `truncated`), plus optional constant `partitions`. `--max-metadata-bytes` bounds a manifest or Parquet input before parsing, row groups are capped at 100,000, and `--max-predicate-terms` bounds the predicate expression nodes.
