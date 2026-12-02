# ONNX Tensor-Lifetime Memory Planner

An offline Rust CLI that reads a bounded ONNX protobuf model, estimates tensor sizes from value metadata, derives graph-order lifetimes, and simulates deterministic best-fit reuse for intermediate tensors. Initializers are listed but excluded from transient activation memory; graph outputs remain live through the graph horizon.

```sh
cargo run --locked -- model.onnx [report.json]
```

The JSON report includes per-tensor shape, type, byte count, lifetime, allocation offset, peak-live bytes and contributors, reserved high-water bytes, fragmentation slack, and diagnostics. Unknown or symbolic dimensions, missing types, unsupported types, and size overflow produce diagnostics and are excluded from byte allocation. Input files are limited to 64 MiB and protobuf repeated items to one million.

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```
