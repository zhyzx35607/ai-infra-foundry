# ONNX Quantization Error Analyzer

This standalone Rust analyzer compares integer quantization candidates using bounded ONNX-style graph metadata and supplied calibration statistics. It never loads ONNX protobufs, executes a model, or requires a GPU. Graph inputs are compact JSON descriptions of tensor metadata and node connectivity.

## Run

Run the checked-in combined fixture:

```sh
cargo run --offline --manifest-path projects/onnx-quantization-analyzer/Cargo.toml -- projects/onnx-quantization-analyzer/fixtures/synthetic.json
```

The CLI also accepts graph metadata, calibration, and candidate configurations as separate files:

```sh
cargo run --offline --manifest-path projects/onnx-quantization-analyzer/Cargo.toml -- \
  --graph projects/onnx-quantization-analyzer/fixtures/graph.json \
  --calibration projects/onnx-quantization-analyzer/fixtures/calibration.json \
  --candidates projects/onnx-quantization-analyzer/fixtures/candidates.json
```

With no arguments, the CLI reads a combined document from standard input. Output is deterministic JSON; candidate order follows the input, tensors sort by name, and sensitivity entries sort by descending per-element MSE with tensor name as a tie-breaker.

## Input

The combined document has `graph`, `calibration`, and `candidates` fields. A graph contains a `tensors` array (`name`, positive `shape` dimensions, and numeric `dtype`) and a topologically ordered `nodes` array (`name`, ONNX `op`, tensor-name `inputs`, and `outputs`). The analyzer supports float16/32/64, bfloat16, and signed or unsigned 8/16/32/64-bit tensor metadata. It recognizes Identity, Relu, Clip, Add, Sub, Mul, Div, MatMul, Gemm, Conv, AveragePool, GlobalAveragePool, MaxPool, Softmax, Sigmoid, Tanh, Reshape, Transpose, Flatten, and Concat. Unknown operators remain analyzable through connectivity propagation and are listed with node-level diagnostics.

Calibration is an object keyed by tensor name. Supply either a range such as `{"min": -1.0, "max": 1.0}` or a histogram such as `{"edges": [-1.0, 0.0, 1.0], "counts": [12.0, 20.0]}`. Histogram counts are nonnegative bin weights and there must be one more edge than count. Candidate configurations contain a name, `bits` from 2 through 16, and `symmetric`; optional `narrow_range` controls integer endpoints, and optional `min`/`max` override the quantization bounds while the supplied calibration still defines the data distribution.

The separate graph JSON file is limited to 8 MiB; a combined input document is limited to 16 MiB. Both forms enforce at most 100,000 tensors/nodes, rank 16, dimensions up to 1,000,000,000, and one billion total declared elements. Calibration and candidate JSON inputs also have byte limits.

## Estimates and limits

The estimator uses a uniform quantization-noise contribution of `step² / 12` for in-range values. Range-only calibration models values uniformly across its interval; each histogram bin models values uniformly within that bin. It separately integrates clipped tail error and reports clipping fraction, representable range, quantization MSE, clipping MSE, and total MSE. Calibration and candidate bounds, histogram edges/counts, integer widths, and graph connectivity are validated before analysis.

Sensitivity is ranked by each calibrated tensor's estimated per-element MSE. The layerwise report accumulates local output quantization MSE and input error through graph connectivity, assuming independent input errors and unit operator gain. Shared ancestors and repeated inputs can produce correlated errors at merges, so this propagation is approximate. Reports call out these assumptions, missing calibration, unsupported operators, and whether ranges or histograms limit certainty. Propagation does not model operator Jacobians, weights, or task-level accuracy, so the totals are analytical comparisons rather than predictions of model quality. Each comparison includes the full candidate configuration used.
