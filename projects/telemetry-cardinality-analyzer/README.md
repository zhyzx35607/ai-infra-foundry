# Telemetry Attribute Cardinality Analyzer

`telemetry-cardinality-analyzer` reads JSON Lines samples with a `metric` string and an `attributes` object. It counts distinct metric-plus-attribute series, reports per-attribute distinct values and the most frequent values, and checks configured per-metric budgets.

Every report labels counts as `exact` or `estimate`; `series_count` is exact in exact mode and estimated in HLL mode. The default HyperLogLog estimator uses `2^precision` one-byte registers per metric and per observed attribute. Its asymptotic relative standard error is approximately `1.04 / sqrt(2^precision)` (one standard error, not a confidence interval); precision is configurable from 4 through 18 and reported with the estimator/hash description. The analyzer uses a stable FNV-1a hashing with a 64-bit avalanche finalizer, and reports are deterministic. Top-value reports and joint attribute/value-combination reports each use bounded Space-Saving tables of at most `--max-tracked-values` entries. Retained sample counts are upper-bound estimates and each entry exposes its additive `error_bound`; entries outside the table are omitted. Exact mode uses the same bounded contributor tables, while the distinct series and distinct attribute-value counts are exact. Exact series mode stores each distinct encoded series and aborts above `--max-exact-series`; with the metric and attribute caps, its series-key memory is O(metrics × (attributes + 1) × max-exact-series × max-line-bytes). Exact distinct-attribute counts use the same per-counter cap. Input is processed one bounded line at a time, controlled by `--max-line-bytes`; an oversized line is an error. The metric and per-metric attribute state is capped by `--max-metrics` and `--max-attributes-per-metric` (both fail closed when exceeded). Thus approximate mode uses O(metrics × attributes × 2^precision + metrics × tracked-values × attributes) state, independent of input length. Malformed JSON and structurally invalid samples are counted and skipped.

String values are trimmed by default. `--lowercase` lowercases attribute names and string values. Reports sort metrics and attributes lexically, and top values by descending sample count then lexical value.

```sh
cargo run --manifest-path projects/telemetry-cardinality-analyzer/Cargo.toml --locked -- - \
  --mode hll --precision 12 --budget request.duration=5000 < samples.jsonl

cargo run --manifest-path projects/telemetry-cardinality-analyzer/Cargo.toml --locked -- \
  --benchmark-samples 100000 --benchmark-cardinality 20000 --seed 7 \
  --budget request.duration=5000
```

Synthetic generation is deterministic for a given seed and sample count. It generates a configurable number of distinct `trace_id` values on one metric, suitable for seeded scaling and budget checks.
