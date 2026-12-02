# Embedding Threshold Calibrator

An offline tool for selecting similarity-score operating thresholds from labeled embedding pairs. It uses no models or external datasets.

Each nonblank JSONL line has a required `score` in `[0, 1]`, a required boolean `label`, and an optional `segment` string. Unknown fields, non-finite scores, empty segment names, oversized lines, and inputs above the configured row bound are rejected.

Run `cargo run --offline --manifest-path projects/embedding-threshold-calibrator/Cargo.toml -- projects/embedding-threshold-calibrator/fixtures/labeled-pairs.jsonl`. Pass `-` as the input path to read standard input. `--max-rows N` sets the ingestion bound up to one million rows.

The command emits one stable JSON object containing the selected threshold, the full observed-score threshold curve, confusion counts, precision, recall, F1, per-segment best points, and calibration warnings. A score is predicted positive when it is greater than or equal to the threshold. The selected point maximizes F1, with ties resolved by higher precision and then higher threshold.
