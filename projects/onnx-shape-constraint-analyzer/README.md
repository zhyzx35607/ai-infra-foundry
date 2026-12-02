# ONNX Static Tensor-Shape Constraint Analyzer

Reads a bounded ONNX protobuf model and propagates known tensor shapes through
Identity, Transpose, Reshape, MatMul, and common elementwise arithmetic and
broadcast operators. It emits JSON with inferred tensor shapes and diagnostics
for incompatible dimensions, unresolved dimensions, invalid permutations, and
operators outside the supported set. This is a static analyzer, not a complete
ONNX type checker; unsupported operators do not receive guessed output shapes.

Run the analyzer with a model path or `-` to read from standard input. The
default model size limit is 64 MiB.

```sh
cargo run --manifest-path projects/onnx-shape-constraint-analyzer/Cargo.toml -- MODEL.onnx
cargo run --manifest-path projects/onnx-shape-constraint-analyzer/Cargo.toml -- --max-bytes 1048576 - < MODEL.onnx
cargo test --manifest-path projects/onnx-shape-constraint-analyzer/Cargo.toml
cargo clippy --manifest-path projects/onnx-shape-constraint-analyzer/Cargo.toml --all-targets -- -D warnings
```
