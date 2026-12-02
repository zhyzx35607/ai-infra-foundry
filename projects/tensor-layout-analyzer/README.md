# Tensor Layout Analyzer

An offline Rust analyzer for tensor element layouts. It checks dimensions and byte arithmetic, identifies contiguous layouts, and predicts whether layout transformations can be represented as views. The command reads one JSON request per line from standard input and emits one versioned JSON response per line. Malformed requests are rejected structurally without terminating the stream.

Run from this directory with `cargo run --release`. Each request uses schema version `1` and includes `shape`, `dtype`, `layout`, and `operation`:

```json
{"version":1,"shape":[2,3],"dtype":"f32","layout":{"kind":"row_major"},"operation":{"kind":"analyze"}}
{"version":1,"shape":[2,3],"dtype":"f32","layout":{"kind":"strided","strides":[4,1]},"operation":{"kind":"permute","axes":[1,0]}}
```

Layout kinds are `row_major`, `column_major`, and `strided`; explicit strides are measured in elements. Supported dtypes are `bool`, signed and unsigned integers (`i8` through `i64`, `u8` through `u64`), and floating point (`f16`, `f32`, `f64`). Operations are `analyze`, `reshape` with `shape`, `permute` with `axes`, `slice` with `axis`, `start`, `end`, and optional `step`, and `batch` with `axis` and `count`. Responses always carry `version: 1`, an `ok` flag, and either analysis results or a stable rejection code and explanation.

All arithmetic is checked. Shapes and strides are metadata only; no tensor storage is allocated or read. Build, format, lint, and test locally with `cargo test`, `cargo fmt --check`, and `cargo clippy --all-targets -- -D warnings`.
