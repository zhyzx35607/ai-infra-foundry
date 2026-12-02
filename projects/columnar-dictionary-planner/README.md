# Columnar Dictionary-Encoding Cost Planner

Estimate stored bytes and decoding work for plain, dictionary, and run-length encodings from bounded per-column statistics. Dictionary IDs are bit-packed; dictionary values and metadata are accounted separately and the total is aligned. Run-length estimates use one run per non-null row, a conservative ordering bound because histograms do not reveal row order. The histogram is validated and currently provides an explicit frequency model without assuming sorted values. Nulls are omitted from value payloads.

Input is one JSON object on stdin:

```json
{"config":{"metadata_bytes":16,"alignment_bytes":8,"decode_work_per_value":1.0,"dictionary_lookup_work":0.25},"columns":[{"name":"country","row_count":100000,"cardinality":12,"value_width_bytes":8,"null_fraction":0.02}]}
```

`frequencies`, when supplied, is a positive count per distinct value and must sum to the rounded non-null row count. `row_count` is limited to one billion, cardinality to 100 million, value width to 1 MiB, input to 16 MiB, and the workload to 10,000 columns. Output is deterministic and sorted by column name; each column explains its byte-based recommendation and reports decode work for all three formats.

```sh
cargo run --offline --manifest-path projects/columnar-dictionary-planner/Cargo.toml --bin columnar-planner -- < workload.json
cargo test --offline --manifest-path projects/columnar-dictionary-planner/Cargo.toml
cargo fmt --manifest-path projects/columnar-dictionary-planner/Cargo.toml -- --check
cargo clippy --offline --manifest-path projects/columnar-dictionary-planner/Cargo.toml --all-targets -- -D warnings
```
