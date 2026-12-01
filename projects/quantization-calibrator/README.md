# Quantization calibrator

Standalone Rust planner for bounded activation traces. It compares symmetric and asymmetric integer quantizers, min/max, percentile-clipped, and histogram ranges, and per-tensor or per-channel calibration. Output includes measured reconstruction MAE and maximum error on a deterministic bounded reservoir, saturation, storage reduction versus f32, a bit-width latency proxy, budget violations, and rationale.

Run the suite and strict lint with:

```sh
cargo test --manifest-path projects/quantization-calibrator/Cargo.toml
cargo clippy --manifest-path projects/quantization-calibrator/Cargo.toml --all-targets -- -D warnings
cargo run --manifest-path projects/quantization-calibrator/Cargo.toml -- --generate 100000 --seed 7 --bits 4,8,16
```

Input schema version 1 is a JSON object with bounded per-layer metadata and weight and activation observations. Example:

```json
{"schema_version":1,"layers":[{"name":"dense","channels":2,"weight_shape":[2,2],"weights":[-1.0,0.2,0.5,1.1],"observations":[-0.5,0.1,0.3,0.9]}]}
```

Use `--input trace.json` to read one. Inputs are limited to 8 MiB, 2,000,000 values, 4096 layers, and 4096 channels per layer. Generated traces use `--generate N`, `--channels N`, and `--seed N`; `--error-budget F` marks each result that exceeds the requested MAE. Output is a versioned JSON comparison document with separate layer weight and activation recommendations. `weights` and `observations` are interleaved by channel index for per-channel estimates. No model-serving runtime is needed.
