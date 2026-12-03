# GGML Q4_0 and Q8_0 block matrix-vector products

This standalone Rust crate reads the packed GGML `Q4_0` and `Q8_0` formats and computes row-major matrix-vector products on the CPU. It includes an independent scalar path that expands decoded weights to `f32` before multiplying, so packed interpretation and fused-kernel results can be checked without model files, a GPU, or an inference runtime. The fused path decodes blocks as it accumulates each row and does not build a floating-point copy of the weight matrix.

## Block layouts

Each block represents 32 consecutive matrix values. Its two-byte scale is an IEEE-754 binary16 (FP16) value stored little-endian; the following payload bytes are consumed in order.

| Format | Bytes | Layout and decoded value |
| --- | ---: | --- |
| `Q4_0` | 18 | `d: f16-le`, then 16 packed bytes. For payload byte `qs[i]`, the low nibble represents element `i` and the high nibble represents element `i + 16`, for `i = 0..15`. Each unsigned nibble `n` decodes as `d * (n - 8)`. |
| `Q8_0` | 34 | `d: f16-le`, then 32 signed two's-complement `i8` values. Element `i` decodes as `d * qs[i]`. |

Blocks are laid out in row-major order, with each row's consecutive 32-value blocks stored contiguously. This project consumes already-quantized GGML blocks; it does not load GGUF/model files or perform quantization.

## Shape and execution

`cols` must be a positive multiple of 32 so a row never ends in a partial block. The packed buffer must contain exactly `rows * (cols / 32) * block_bytes` bytes, with overflow and supported-size checks applied before indexing or allocation. The input vector has exactly `cols` finite `f32` entries. Rows are independent and may be split among 1–256 workers; each row visits blocks and values in a fixed order, so changing worker count does not change that row's accumulation order. Unsupported formats and malformed or truncated inputs return errors.

## Run

Verify both formats using seeded input, compare each fused result to the decoded-weight reference, and exercise truncated-input rejection:

```sh
cargo run --release -- verify --seed 42 --rows 512 --cols 2048
```

Run the throughput comparison on the same workload:

```sh
cargo run --release -- bench --seed 42 --rows 512 --cols 2048
```

Both commands accept `--workers N` to choose row workers. `verify` reports the maximum absolute error and uses the declared comparison tolerance `abs_tol = 1e-5`, `rel_tol = 2e-5`, requiring `abs(actual - reference) <= abs_tol + rel_tol * abs(reference)` for every output. `bench` reports fused packed-kernel and decode-then-multiply throughput; timing is informational and depends on the host.

Run formatting, linting, and release tests with:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --release
```
