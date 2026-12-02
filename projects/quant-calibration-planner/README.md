# Quantization Calibration Planner

Selects an offline calibration subset from per-sample activation summaries. It does not load model weights or raw examples.

## Input format

The input is one JSON object with `version: 1` and a `samples` array. Each sample has a unique nonempty `id`, positive `bytes` cost, optional JSON `metadata`, and a `layers` object. Each layer feature has finite `min` and `max` activation values and a nonempty `histogram` array of finite, nonnegative bin counts with positive total mass. Every sample must have the same layers and matching histogram bin counts per layer. Histogram bins are assumed to be aligned across samples for a given layer. The planner rejects inconsistent or malformed input. Inputs and options are each limited to 64 MiB, the pool to 100,000 samples, and each histogram to 4,096 bins.

Example:

```json
{"version":1,"samples":[{"id":"example-a","bytes":128,"metadata":{"source":"synthetic"},"layers":{"encoder.0":{"min":-2.1,"max":3.4,"histogram":[2,7,1]}}}]}
```

## Run

The options file accepts nonnegative `coverage_weight` (default 0.7), nonnegative `diversity_weight` (default 0.3), optional positive `max_samples`, optional positive `max_bytes`, and `seed` (default 0). At least one objective weight must be positive.

```sh
cargo run --offline -- plan fixtures/samples.json fixtures/options.json
```

At each step the selector chooses the feasible sample with the greatest weighted objective gain per byte. Coverage is the average across layers of the selected min/max envelope as a fraction of the candidate pool's envelope. Diversity is the average across layers of mean pairwise total-variation distance between selected normalized histograms. The two objectives are normalized by the sum of their weights. Equal gain-per-byte ratios use a seeded stable hash of candidate position. Selection ends when no remaining sample fits the budget. JSON output includes each sample's objective marginal gain and gain per byte, total cost, per-layer range and histogram-bin coverage, and a range-based saturation-risk estimate (`1 - covered_range_fraction`). These metrics describe the supplied summary features; no model weights or raw examples are read.

## Verification

```sh
cargo test --offline
cargo clippy --offline -- -D warnings
```
