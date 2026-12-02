# Quantized Kernel Evaluator

This offline Rust tool compares a reference matrix multiplication with versions using quantized and dequantized right-hand-side weights. Fixtures are deterministic JSON and require no accelerator or model download.

Run the evaluator with `cargo run --manifest-path projects/quantized-kernel-evaluator/Cargo.toml -- projects/quantized-kernel-evaluator/fixtures/tiny-matmul.json`.

Fixtures specify `lhs` as an M×K matrix and `rhs` as a K×N matrix, with row-major values. Quantization candidates combine bit widths from 2 through 16, symmetric or asymmetric ranges, and per-tensor or per-output-channel scaling. The optional calibration range is shared across quantization groups. Values outside that range are clipped during quantization.

JSON reports include weight and output max absolute error, RMSE, relative L2 error, cosine similarity, packed-bit weight storage, float32 scale/zero-point metadata storage, MAC count, and the simple estimate `MAC count × bit width`. Compute values are estimates for comparison and do not model a particular hardware implementation.
