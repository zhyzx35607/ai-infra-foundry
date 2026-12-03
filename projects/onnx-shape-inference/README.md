# ONNX-like symbolic shape inference

A standalone Rust engine for a small, versioned tensor graph IR. Dimensions are encoded as nonnegative integers, symbol strings, `null` for unknown, or expression objects. Inference distinguishes statically proven results, conditional derived shapes, and unknown rank/dimensions, and reports unresolved constraints with node provenance.

Run inference with:

```sh
cargo run --manifest-path projects/onnx-shape-inference/Cargo.toml -- infer projects/onnx-shape-inference/fixtures/dynamic_transformer.json --json
```

The supported IR version is `1`. Graphs declare `ir_version`, optional `name`, typed `inputs`, node `outputs`, graph `outputs`, optional `initializers`, and optional `value_info`. Operator options are JSON attributes on each node. See `fixtures/dynamic_transformer.json` for a compact dynamic-shape example.

Version 1 includes reshape, broadcast/elementwise arithmetic, matrix multiplication, convolution, concatenation, slicing, gather, transpose, and reductions. The CLI emits stable pretty-printed JSON with a `value_status` entry for each inferred tensor. `proven` means its rank and dimensions have usable known or named-symbol forms, `conditional` marks expression-derived dimensions or unresolved constraints, and `unknown` marks an unknown rank or dimension. `fixtures/cli_statuses.json` exercises all three output statuses and includes a provenance-bearing unresolved constraint.
