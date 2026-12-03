# Offline activation quantization calibrator

`aqcal` derives reproducible int8 and int4 quantization parameters from bounded activation samples or pre-aggregated streaming histograms. It runs on CPU and uses only synthetic or user-supplied inputs; no model weights, GPU, or proprietary corpus is needed.

## Input formats

Version 1 sample JSONL records use `version`, `shape`, `axis`, `signedness`, `sample_budget`, and `values`. Multiple records may split one flattened tensor into chunks; metadata must match and the joined value count must equal the shape product. `axis` is either a zero-based channel axis or `null`. `signedness` is `signed` or `unsigned`. Values must be finite, dimensions nonzero, rank at most 16, and the declared budget and hard input cap are enforced.

```json
{"version":1,"shape":[3,4],"axis":1,"signedness":"signed","sample_budget":12,"values":[0.05,1.0,-0.5,5.0,-0.1,2.0,0.5,-4.0,0.15,-1.0,0.25,3.0]}
```

Histogram JSONL records add `kind:"histogram"`, `min`, `max`, `bins`, and `counts`. Repeated records with the same metadata add their counts elementwise, which lets producers submit bounded histogram updates. Counts are one bin row when `axis` is null, or channel-major `shape[axis] * bins` counts otherwise. Bin centers approximate the source values when estimating reconstruction metrics.

```json
{"kind":"histogram","version":1,"shape":[3,4],"axis":1,"signedness":"signed","sample_budget":12,"min":-4.0,"max":5.0,"bins":4,"counts":[0,2,0,0,0,1,0,0,1,0,0,0,0,0,0,1]}
```

The compact binary format uses magic `AQCB`, a little-endian version, and a kind byte (`0` for samples, `1` for histograms), followed by fixed-width metadata, dimensions, and little-endian payload values/counts. The decoder validates lengths before allocation, rejects trailing bytes, and applies the same bounds as JSONL.

## Calibration and reports

The library scans sample inputs once for exact min/max and reconstruction metrics. Percentile and MSE calibration use a deterministic Algorithm R reservoir with an explicit seed and a bounded per-group capacity. Histogram percentile and MSE use count-weighted bin centers. Calibration can use one tensor range, one range per axis channel, or grouped ranges. Reports include scale and zero-point per group, saturation rate, MAE, MSE, cosine similarity, packed quantized size, and memory savings compared with float32 input storage.

```sh
cargo run --manifest-path projects/llm-activation-quant-calibrator/Cargo.toml -- \
  calibrate --input projects/llm-activation-quant-calibrator/fixtures/activations-v1.jsonl \
  --bits 8 --scheme percentile --percentile 99.9

cargo run --manifest-path projects/llm-activation-quant-calibrator/Cargo.toml -- \
  compare --input projects/llm-activation-quant-calibrator/fixtures/activations-v1.jsonl --bits 4

cargo run --manifest-path projects/llm-activation-quant-calibrator/Cargo.toml -- \
  fixture --output /tmp/activations.aqcb --format binary
```

`calibrate` emits one compact JSON report line; `compare` emits reports for min/max, percentile, symmetric, asymmetric, and MSE candidates. Reports contain no timestamps or random state, so identical inputs and arguments produce identical output bytes. Invalid schemas and unsupported bounds exit nonzero with a diagnostic on stderr.

## Verification

```sh
cargo test --manifest-path projects/llm-activation-quant-calibrator/Cargo.toml
cargo clippy --manifest-path projects/llm-activation-quant-calibrator/Cargo.toml --all-targets -- -D warnings
```
