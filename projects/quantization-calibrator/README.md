# Quantization calibrator

Standalone Rust planner for bounded activation traces. It compares symmetric and asymmetric integer quantizers, min/max, percentile-clipped, and histogram ranges, and per-tensor or per-channel calibration. Output includes measured reconstruction MAE and maximum error on a deterministic bounded reservoir, saturation, storage reduction versus f32, a bit-width latency proxy, budget violations, and rationale.

Run the suite and strict lint with:

```sh
cargo test --manifest-path projects/quantization-calibrator/Cargo.toml
cargo clippy --manifest-path projects/quantization-calibrator/Cargo.toml --all-targets -- -D warnings
cargo run --manifest-path projects/quantization-calibrator/Cargo.toml -- --generate 100000 --seed 7 --bits 4,8,16
```

Input is JSONL. Each line is a schema version 1 JSON object with `schema_version`, `channels`, and a flat interleaved `observations` array. Channel count must stay constant across records. Example:

```json
{"schema_version":1,"channels":2,"observations":[-1.0,0.2,0.5,1.1]}
```

Use `--input trace.jsonl` to read a stream. Records are limited to 8 MiB each, with 2,000,000 total observations and 4096 channels. Calibration retains a bounded per-channel reservoir and histogram. Evaluation replays the JSONL file and accumulates clipping, MAE, MSE, and maximum absolute error over all valid observations. Generated traces use `--generate N`, `--channels N`, and `--seed N`; `--error-budget F` marks each result that exceeds the requested MAE. Output is a versioned JSON comparison document. No model-serving runtime is needed.
