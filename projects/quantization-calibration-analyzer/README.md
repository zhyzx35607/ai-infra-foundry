# Quantization Calibration Analyzer

This dependency-free Python package compares signed or unsigned uniform affine quantization calibration choices using finite representative tensor values. It reads JSON Lines incrementally, checks declared shapes and configured byte/value bounds, and reports scales, zero points, clipping, MAE, RMSE, and saturation rates. Reports use a stable, versioned JSON schema.

Each input line is an object with a name (optional), an explicit shape, and flattened values:

```json
{"name":"activation","shape":[2,3],"values":[-1.0,0.0,0.5,1.0,2.0,100.0]}
```

The checked-in synthetic samples are reproducible with `python3 tests/generate_fixture.py`, which uses fixed seed 272 for generated channel values.

Run from this directory with `python -m quantization_calibration_analyzer samples.jsonl --axis 1 --percentile 99 --error-budget 0.02`. Strategies are min-max, percentile clipping, and histogram clipping; use `--strategies minmax,histogram` to select a subset. `--max-bytes` and `--max-values` bound ingestion. Per-channel metrics are enabled with `--axis`; without it, each tensor is calibrated as one group. A successful comparison prints JSON to stdout or `--output report.json`. Exit status 1 indicates at least one reported budget exceedance; invalid input returns 2.

The histogram method accumulates a fixed number of bins over each channel's observed range and trims tails according to the selected percentile. Percentile estimates use deterministic order statistics. Error metrics are measured on all observed values after quantization with calibration values outside the selected range saturating at the nearest quantized endpoint.
