# Parquet Pruning Planner

Plans conservative row-group selection from Parquet column statistics. It reads file metadata only and never requests data pages. Missing, malformed, or incompatible statistics produce `unknown` evidence and retain the row group.

The `parquet_pruning_planner` library exposes `Predicate`, `Scalar`, `Report`, `GroupReport`, and `Evidence`. Call `plan_file(path, &predicate, max_metadata_bytes, max_predicate_terms)` to obtain a typed report without invoking the CLI; the executable uses this same API and serializes the report as JSON.

```sh
cargo run --manifest-path projects/parquet-pruning-planner/Cargo.toml -- data.parquet --predicate '{"op":"ge","column":"age","value":21}'
```

Predicates support `eq`, `lt`, `le`, `gt`, `ge`, and recursive `and`. Scalars are JSON numbers, strings, or booleans. `--max-metadata-bytes` bounds the input file size before parsing, and `--max-predicate-terms` bounds the number of leaf comparisons.
