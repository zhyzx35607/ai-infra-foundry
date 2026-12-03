# Streaming embedding drift monitor

Offline Rust CLI for comparing baseline and production embedding streams. It updates fixed-memory sketches as JSONL rows arrive and does not retain raw vectors. A summary stores per-coordinate Welford moments and fixed histograms, vector-norm summaries, and seeded random-projection moments and histograms. Optional tenant or slice summaries use a bounded label map. Retained sketch memory depends on the configured dimension, bin count, projection count, and slice cap, not the number of ingested rows.

## Input schema

Each non-empty JSONL line is either a numeric vector or an object containing an `embedding` array. Objects may include a string `tenant` or `slice` label. Use `--slice-field FIELD` to select a different object field. Vectors must have the configured dimension and finite numeric values. `null` elements follow the selected missing-value policy, which defaults to `reject` and also supports `drop-row` and `zero`. Other malformed values and dimension mismatches fail with a line number.

```jsonl
[0.1, 0.2, 0.3]
{"embedding":[0.4,0.5,0.6],"tenant":"north"}
{"embedding":[0.7,0.8,0.9],"slice":"mobile"}
```

## Commands

Create a baseline, summarize a current batch, and compare the summaries:

```sh
cargo run --manifest-path projects/embedding-drift-monitor/Cargo.toml -- baseline 3 reference.jsonl baseline.json --bins 64 --projections 16 --seed 0x304
cargo run --manifest-path projects/embedding-drift-monitor/Cargo.toml -- update baseline.json production.jsonl current.json --max-samples 100000
cargo run --manifest-path projects/embedding-drift-monitor/Cargo.toml -- compare baseline.json current.json --min-samples 30
```

`compare` also accepts a JSONL input directly. Compare a labeled slice with `--slice north` or use `slice-compare` with the same arguments. A label must be present in both summaries. Sweep one threshold over a CSV list and receive a JSON report for each point:

```sh
cargo run --manifest-path projects/embedding-drift-monitor/Cargo.toml -- compare baseline.json production.jsonl --slice north --missing drop-row
cargo run --manifest-path projects/embedding-drift-monitor/Cargo.toml -- sweep baseline.json current.json --metric mmd --values 0.05,0.1,0.2
cargo run --manifest-path projects/embedding-drift-monitor/Cargo.toml -- benchmark 100000
```

Supported sweep metrics are `mean`, `variance`, `cosine`, `psi`, `wasserstein`, `mmd`, and `projection`. Baseline options include `--bins`, `--projections`, and `--seed`. Stream options include `--max-samples`, `--max-line-bytes`, `--max-slices`, `--slice-field`, and `--missing`. The defaults are 64 bins, 16 projections, 1,000,000 samples, a 1,000,000-byte line limit, and 64 slices in the CLI. Hard limits also cap dimensions, total histogram cells, projections, labels, and slices.

## Metrics and reports

Reports include cosine distance between centroids, standardized per-dimension and norm shifts, symmetric variance ratios, histogram CDF distance, PSI, histogram-based Wasserstein distance, and sliced MMD over seeded projection histograms. Projection and norm histograms also include their PSI and Wasserstein diagnostics. Histograms provide fixed-memory quantile approximations through the Rust library API. Each report has `stable`, `drift_detected`, or `insufficient_evidence` status and `stable`, `moderate`, `high`, `critical`, or `insufficient_evidence` severity. Slice comparison reports the same metrics for one label. Thresholds are configurable through CLI options and the library `Policy`.

`compare` exits with status 0 for stable or insufficient evidence, status 1 for detected drift, and status 2 for invalid input or configuration. Summary reports are deterministic for identical input, configuration, and seed. Metrics are descriptive screening signals based on bounded histograms and moments, not inferential confidence intervals.
