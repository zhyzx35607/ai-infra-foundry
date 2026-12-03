# CPU INT4 quantized GEMM

This standalone Rust crate packs FP32 weights into signed or unsigned INT4 nibbles and multiplies an FP32 input matrix by those quantized weights on the CPU. The library includes unpacking, per-group quantization metadata, a tiled GEMM path with scalar handling for tails, an independent high-precision reference path, and absolute-error summaries.

Weights and inputs use row-major layouts. A weight matrix has shape `[K, N]`, an input matrix has shape `[M, K]`, and the output has shape `[M, N]`. Quantization groups follow each output channel's K axis. Partial final groups are supported, so K does not need to be a multiple of the group size. Signed INT4 represents values in `[-8, 7]`; unsigned INT4 represents values in `[0, 15]` with per-group zero points.

## Run

Run the behavioral tests and lint checks from this directory:

```sh
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
```

Run the default benchmark across odd and regular shapes for both quantization formats:

```sh
cargo run --release -- bench
```

Run the compact odd-dimension demo or supply a single `M K N` shape:

```sh
cargo run --release -- demo
cargo run --release -- bench 128 513 257 --iterations 5 --group-size 64 --kind unsigned
```

The benchmark reports weight packing throughput, GEMM GFLOP/s, packed and FP32 weight footprint, and error diagnostics relative to the high-precision reference. Use `--seed` for repeatable inputs and `--kind signed|unsigned` to select the format.
