# ONNX Shape Analyzer

An offline, dependency-free analyzer for a bounded subset of ONNX protobuf models. It reports graph tensor shapes, shape conflicts, unsupported operators, unresolved dimensions, and peak known intermediate tensor bytes without running inference.

The reader accepts models up to 16 MiB and limits protobuf nesting and field counts. The analyzer supports MatMul, Gemm, Conv, Reshape with int64 initializer targets, Transpose, common binary elementwise broadcasting, and shape-preserving unary operators. Unknown dimensions remain explicit in reports.

```sh
python3 -m onnx_shape_analyzer model.onnx
python3 -m pytest -q
python3 -m ruff check .
```

The CLI emits deterministic sorted JSON. It exits 0 for clean analysis, 1 for detected shape conflicts, and 2 for malformed or inaccessible models.
