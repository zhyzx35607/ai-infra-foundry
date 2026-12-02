# ONNX Quantization Error Analyzer

A bounded, deterministic analyzer for estimating uniform integer quantization error from ONNX-style graph metadata and supplied calibration statistics. It does not execute the model and has no GPU dependency. Supported operators are analyzed using tensor connectivity and local quantization noise estimates; unsupported operators and assumptions are reported explicitly.

Input JSON combines `graph`, `calibration`, and `candidates` fields. `graph.tensors` entries provide a unique name, a bounded nonnegative shape, and a numeric `dtype`; `graph.nodes` entries provide an operator name plus tensor-name `inputs` and `outputs`. Calibration entries are keyed by tensor name and provide either finite `min`/`max` bounds or a histogram, as supported by the analyzer. Each candidate specifies a name, integer bit width, and whether its range is symmetric. Symmetric ranges are signed around zero; asymmetric ranges span the observed minimum and maximum.

Run the checked-in synthetic example with:

```sh
cargo run --offline --manifest-path projects/onnx-quantization-analyzer/Cargo.toml -- projects/onnx-quantization-analyzer/fixtures/synthetic.json
```

The analyzer emits one deterministic JSON report with candidate comparisons, per-tensor error estimates and sensitivity ranking, layerwise propagation, unsupported-operator diagnostics, and uncertainty notes. Estimates are analytical approximations based on supplied calibration data; they are not a substitute for model execution or task-level accuracy evaluation.
