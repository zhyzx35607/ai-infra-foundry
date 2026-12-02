# Activation Quantization Calibration Analyzer

Offline Rust analyzer for bounded JSONL activation samples. Each input line has a flattened numeric `values` array, matching positive `shape`, and optional `name`. For example:

```json
{"name":"activation","shape":[1,4],"values":[-1,0,1,100]}
```

Run `cargo run -- --input samples.jsonl --axis 1 --bits 8 --percentile 99 --histogram-bins 512 --max-bytes 64000000 --max-values 10000000`. The deterministic JSON report compares min/max, percentile, and fixed-bin histogram calibration, each with symmetric and asymmetric scale/zero-point parameters and MAE, RMSE, saturation count, and clipping rate. It includes per-tensor and per-channel comparisons. Limits are enforced before analysis; malformed or non-finite records exit with status 2.

Run `cargo test` and `cargo clippy --all-targets -- -D warnings` from this directory.
