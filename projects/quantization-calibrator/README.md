# Quantization calibrator

Standalone Rust planner for bounded activation traces. It compares symmetric and asymmetric integer quantizers, min/max, percentile-clipped, and histogram ranges, and per-tensor or per-channel calibration. Output includes measured reconstruction MAE and maximum error on a deterministic bounded reservoir, saturation, storage reduction versus f32, a bit-width latency proxy, budget violations, and rationale.

Run the suite and strict lint with:

```sh
cargo test --manifest-path projects/quantization-calibrator/Cargo.toml
cargo clippy --manifest-path projects/quantization-calibrator/Cargo.toml --all-targets -- -D warnings
cargo run --manifest-path projects/quantization-calibrator/Cargo.toml -- --generate 100000 --seed 7 --bits 4,8,16
```

Input schema version 1 is a JSON object with `schema_version`, `channels`, and a flat interleaved `observations` array. Example:

```json
{"schema_version":1,"channels":2,"observations":[-1.0,0.2,0.5,1.1]}
```

Use `--input trace.json` to read one. Inputs are limited to 8 MiB, 2,000,000 observations, and 4096 channels. Generated traces use `--generate N`, `--channels N`, and `--seed N`; `--error-budget F` marks each result that exceeds the requested MAE. Output is a versioned JSON comparison document. No model-serving runtime is needed.
