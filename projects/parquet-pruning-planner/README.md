# Parquet Pruning Planner

Plans conservative row-group selection from Parquet column statistics. It reads file metadata only and never requests data pages. Missing, malformed, or incompatible statistics produce `unknown` evidence and retain the row group.

```sh
cargo run --manifest-path projects/parquet-pruning-planner/Cargo.toml -- data.parquet --predicate '{"op":"ge","column":"age","value":21}'
```

Predicates support `eq`, `lt`, `le`, `gt`, `ge`, and recursive `and`. Scalars are JSON numbers, strings, or booleans. `--max-metadata-bytes` bounds the input file size before parsing, and `--max-predicate-terms` bounds the number of leaf comparisons.
