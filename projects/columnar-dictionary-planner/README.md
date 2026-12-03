# Columnar Dictionary-Encoding Cost Planner

This Rust CLI estimates encoded size and relative decode work for plain, dictionary, and run-length representations from bounded per-column statistics. Per-column recommendations choose the smallest estimated size. The aggregate recommendation compares the total size of each representation across the workload. Decode work is reported separately and does not affect either recommendation.

## Input

The CLI reads one JSON object from stdin. `config` is optional and `columns` is required. This example supplies every configuration field and optional column statistic:

```json
{
  "config": {
    "metadata_bytes": 16,
    "alignment_bytes": 8,
    "run_length_bytes": 8,
    "decode_work_per_value": 1.0,
    "dictionary_lookup_work": 0.25,
    "dictionary_index_decode_work": 0.1,
    "run_length_decode_work_per_run": 0.5
  },
  "columns": [
    {
      "name": "country",
      "row_count": 100000,
      "cardinality": 3,
      "value_width_bytes": 8,
      "null_fraction": 0.02,
      "frequencies": [70000, 25000, 3000],
      "distinct_value_widths_bytes": [2, 2, 2],
      "run_count": 8000
    }
  ]
}
```

Each column requires `name`, `row_count`, `cardinality`, and `value_width_bytes`. `null_fraction` defaults to 0 and must be finite and in `[0, 1]`. The non-null row count `n` is `round(row_count * (1 - null_fraction))`. Cardinality must be zero exactly when `n` is zero, and otherwise cannot exceed `n`. Empty and all-null columns are supported.

`value_width_bytes` is the uniform value width. `frequencies`, when present, gives one positive count per distinct value; the vector length must equal `cardinality` and its sum must equal `n`. `frequency_histogram` is accepted as an alias for `frequencies`; supply only one spelling. `distinct_value_widths_bytes` may be supplied only with frequencies, with one positive width per distinct value. These widths are used for the plain value payload and dictionary values; the RLE estimate uses their frequency-weighted value width. Without this vector, value payloads use `value_width_bytes` uniformly.

`run_count` is the observed total number of runs and takes precedence over a histogram-based estimate. For a non-empty column it must be in `1..=n`; an empty column may specify zero. If `run_count` is absent and frequencies are available, the planner assumes a uniformly randomized row order and estimates:

```text
expected_runs = n + 1 - sum(f_i * f_i) / n
expected_runs_for_value_i = f_i * (n - f_i + 1) / n
```

The second formula weights each value's expected runs by its width when `distinct_value_widths_bytes` is supplied. A frequency histogram describes value counts, not physical order, so this is an expected run count under random ordering rather than a sorted-order estimate. If neither an observed run count nor frequencies are provided, the planner uses the conservative upper bound of one run per non-null row. The output reports the run-count assumption used.

## Cost model

Dictionary indices are fixed-width bit-packed. Their bit width is `ceil(log2(cardinality))`, with zero bits for cardinality zero or one; the index stream uses `ceil(n * bit_width / 8)` bytes. The dictionary value payload is the sum of `distinct_value_widths_bytes` when present, otherwise `cardinality * value_width_bytes`.

Nulls are omitted from value payloads. Each representation includes a null bitmap of `ceil(row_count / 8)` bytes. Before final alignment:

```text
plain payload     = sum(f_i * width_i) when frequencies and distinct widths are present,
                    otherwise n * value_width_bytes
plain total       = plain payload + null bitmap + metadata_bytes
dictionary total  = dictionary values + packed indices + null bitmap + 2 * metadata_bytes
RLE total         = RLE value and run-length payload + null bitmap + metadata_bytes
```

For RLE, each run uses `run_length_bytes`. With uniform widths, payload is `runs * (value_width_bytes + run_length_bytes)`. With randomized-order frequencies and distinct widths, payload is rounded up from `sum(expected_runs_for_value_i * width_i) + expected_runs * run_length_bytes`. With an observed total run count and distinct widths but no per-run value distribution, it uses `run_count * (frequency_weighted_mean_width + run_length_bytes)`. Each complete representation size is rounded up to a multiple of `alignment_bytes`.

Decode work is a configurable, dimensionless operation proxy, not a latency prediction:

```text
plain      = n * decode_work_per_value
dictionary = n * (decode_work_per_value + dictionary_index_decode_work + dictionary_lookup_work)
             + cardinality * decode_work_per_value
run_length = n * decode_work_per_value + estimated_runs * run_length_decode_work_per_run
```

Defaults are `metadata_bytes=16`, `alignment_bytes=8`, `run_length_bytes=8`, `decode_work_per_value=1.0`, `dictionary_lookup_work=0.25`, `dictionary_index_decode_work=0.1`, and `run_length_decode_work_per_run=0.5`. Configuration bounds are metadata at most 1 MiB, alignment in `1..=1 MiB`, run-length width in `1..=16` bytes, and each work factor finite in `0..=1,000,000,000`.

The planner rejects malformed JSON, unknown fields, invalid or inconsistent statistics, duplicate or blank names, and checked size overflow. Bounds are: 16 MiB input; 1–10,000 columns; 0–1,000,000,000 rows; 0–100,000,000 distinct values; 1–1,048,576 bytes per value; at most 1,000,000 histogram and distinct-width entries; and non-empty names up to 256 bytes. Output columns and per-column recommendations are sorted by column name. Equal byte sizes prefer plain, then dictionary, then run-length. Aggregate choice uses the same tie order.

## CLI and checks

The CLI emits compact JSON by default or formatted JSON with `--pretty`. Output contains each column's three estimates, byte deltas versus plain, recommendation and explanation, plus totals and a workload-level recommendation under `aggregate`.

```sh
cargo run --offline --manifest-path projects/columnar-dictionary-planner/Cargo.toml --bin columnar-planner -- --pretty < workload.json
cargo test --offline --manifest-path projects/columnar-dictionary-planner/Cargo.toml
cargo fmt --manifest-path projects/columnar-dictionary-planner/Cargo.toml -- --check
cargo clippy --offline --manifest-path projects/columnar-dictionary-planner/Cargo.toml --all-targets -- -D warnings
```
