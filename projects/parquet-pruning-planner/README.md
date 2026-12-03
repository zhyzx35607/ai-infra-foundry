# Parquet Pruning Planner

Plans conservative row-group selection from Parquet column statistics. It does not decode data pages. Parquet inputs and JSON manifests are bounded while loading; missing, malformed, or incompatible statistics produce `unknown` evidence and retain the row group. For Parquet files, each row group's scan size is the sum of its compressed column-chunk sizes; manifests provide their own `scan_bytes` estimate.

The `parquet_pruning_planner` library exposes `Predicate`, `Scalar`, `Report`, `GroupReport`, and `Evidence`. Call `plan_file(path, &predicate, max_metadata_bytes, max_predicate_terms)` to obtain a typed report without invoking the CLI; the executable uses this same API and serializes the report as JSON. Reports include total bytes, estimated selected bytes, estimated bytes avoided, and row-group/file uncertainty flags. Unknown or invalid statistics retain groups and explain why.

```sh
cargo run --manifest-path projects/parquet-pruning-planner/Cargo.toml -- data.parquet --predicate '{"op":"ge","column":"age","value":21}'
```

Predicates support `eq`, `lt`, `le`, `gt`, `ge`, inclusive `between`, `is_null`, `is_not_null`, and recursive `and`. Scalars are JSON integers, floating-point numbers, strings, or booleans; integer statistics preserve their full `i64` precision. JSON manifests supply `file`, `row_groups` containing nonnegative `row_count` and `scan_bytes`, and per-column `columns` statistics (`min`, `max`, optional `null_count`, and optional `truncated`), plus optional constant `partitions`. The CLI reads at most `--max-metadata-bytes` plus one byte to enforce the bound, caps row groups at 100,000, and bounds predicate expression nodes with `--max-predicate-terms`.
