# int8-matmul-lab

A dependency-free Rust laboratory for symmetric signed-int8 quantization and
blocked matrix multiplication. Values are rounded to nearest (Rust `round`,
ties away from zero) and clamped to `[-127, 127]`; all-zero tensors use scale
1. Per-row scales apply to left-hand rows. Right-hand operands use a single
per-tensor scale. Products accumulate in checked `i32` arithmetic before
dequantization into `f32`.

Run a deterministic synthetic benchmark with:

```sh
cargo run --release -- --m 128 --k 256 --n 96 --seed 7 --block 32
```

The CLI emits one JSON object with dimensions, seed, block size, elapsed kernel
time, nominal throughput in GOP/s, maximum absolute error, mean squared error,
and mean relative error versus a scalar `f32` matrix product. Throughput measures
the blocked quantized kernel only. The reported relative error averages each
element's absolute error divided by `max(abs(reference), f64::EPSILON)`.

Run checks with `cargo test --locked` and
`cargo clippy --all-targets -- -D warnings` from this directory.
