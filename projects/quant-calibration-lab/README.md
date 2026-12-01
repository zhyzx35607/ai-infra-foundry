# Quantization calibration lab

A deterministic Rust calibration engine for bounded activation traces. It compares min-max, sample percentile, and streaming-histogram clipping for symmetric and asymmetric signed integer quantization. Reports include scale, zero point, MSE, maximum absolute error, and saturation rate. The sampler and histogram have fixed configured capacities, so retained calibration state does not grow with tensor length.

Min/max extrema and histogram counts cover the full stream. Percentile bounds and reported quantization error metrics use the deterministic bounded reservoir, whose size is reported as `metric_sample_count`. Histogram bins are rebinned by bin-center estimates when observed extrema expand, so histogram clipping is approximate. The reported calibration memory covers reservoir and histogram payloads.

Build, test, lint, and run a seeded calibration twice with byte comparison:

```sh
cargo test --manifest-path projects/quant-calibration-lab/Cargo.toml
cargo clippy --manifest-path projects/quant-calibration-lab/Cargo.toml --all-targets -- -D warnings
cargo build --release --manifest-path projects/quant-calibration-lab/Cargo.toml
cargo run --quiet --manifest-path projects/quant-calibration-lab/Cargo.toml -- --generate 200000 --distribution outlier --seed 41 > /tmp/calibration-a.json
cargo run --quiet --manifest-path projects/quant-calibration-lab/Cargo.toml -- --generate 200000 --distribution outlier --seed 41 > /tmp/calibration-b.json
cmp /tmp/calibration-a.json /tmp/calibration-b.json
python3 projects/quant-calibration-lab/benches/bounded-memory.py target/release/quant-calibration-lab
```

The synthetic distributions are `normal`, `uniform`, and `outlier`. Set `--capacity`, `--bins`, `--bits`, and `--percentile` to configure calibration. Reports use schema version 1. Input mode accepts a JSON array of finite numeric activations, for example `{"observations":[-1.0,0.25,2.0]}`. Generated and input traces are limited to ten million values, and files to 64 MiB.
