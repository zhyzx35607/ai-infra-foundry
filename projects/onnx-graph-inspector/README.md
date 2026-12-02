# ONNX Graph Inspector

A bounded structural ONNX protobuf reader. It reports node topology, graph input/output/value metadata, initializer shapes and external-data locations, opset imports, aggregate operators and tensor counts, and consistency diagnostics. Tensor payload fields are length-checked and skipped without copying their contents.

## Limits and use

The library exposes `Limits` for total model bytes, nesting depth, parsed field count, metadata string length, and emitted diagnostic count. The CLI accepts matching flags:

```sh
cargo run --manifest-path projects/onnx-graph-inspector/Cargo.toml -- MODEL.onnx \
  --max-bytes 268435456 --max-nesting 64 --max-fields 2000000 \
  --max-string-bytes 1048576 --max-diagnostics 1000
```

JSON output uses ordered maps for deterministic summaries. Exit status is 0 for a graph without unresolved edges or malformed dimensions, 1 for graph consistency errors, and 2 for input or parser errors. External tensor references are warnings in the report and do not by themselves invalidate the graph.

## Verification

```sh
cargo test --manifest-path projects/onnx-graph-inspector/Cargo.toml
cargo clippy --manifest-path projects/onnx-graph-inspector/Cargo.toml --all-targets -- -D warnings
```
