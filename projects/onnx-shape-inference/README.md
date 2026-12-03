# ONNX-like symbolic shape inference

A standalone Rust engine for a small, versioned tensor graph IR. Dimensions are encoded as nonnegative integers, symbol strings, `null` for unknown, or expression objects. Inference distinguishes statically proven results, conditional derived shapes, and unknown rank/dimensions, and reports unresolved constraints with node provenance.

Run inference with:

```sh
cargo run --manifest-path projects/onnx-shape-inference/Cargo.toml -- infer projects/onnx-shape-inference/fixtures/dynamic_transformer.json --json
```

The supported IR version is `1`. Graphs declare `ir_version`, optional `name`, typed `inputs`, node `outputs`, graph `outputs`, optional `initializers`, and optional `value_info`. Operator options are JSON attributes on each node. See `fixtures/dynamic_transformer.json` for a compact dynamic-shape example.
