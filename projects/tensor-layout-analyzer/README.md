# Tensor Layout Analyzer

An offline Rust analyzer for tensor element layouts. It checks dimensions and byte arithmetic, identifies contiguous layouts, validates view storage bounds, detects overlapping addresses, and estimates transactions, cache-line utilization, and temporary-copy size. The command reads one JSON request per line from standard input and emits one versioned JSON response per line. Malformed requests are rejected structurally without terminating the stream.

Run from this directory with `cargo run --release`. Each request uses schema version `1` and includes `shape`, `dtype`, `layout`, and `operation`:

```json
{"version":1,"shape":[2,3],"dtype":"f32","layout":{"kind":"row_major"},"operation":{"kind":"analyze"}}
{"version":1,"shape":[2,3],"dtype":"f32","layout":{"kind":"strided","strides":[4,1]},"operation":{"kind":"permute","axes":[1,0]}}
```

Layout kinds are `row_major`, `column_major`, and `strided`; explicit strides are measured in elements. Supported dtypes include `bool`, `i8`, `u8`, `f16`, `bf16`, `i32`, `f32`, `i64`, and `f64`. Operations include `analyze`, `reshape` with `shape`, `permute` with `axes`, `slice` with `axis`, `start`, `end`, and optional `step`, `batch` with `count`, `broadcast_batch` with `count`, and `estimate`. Estimates accept `tile_shape`, optional `origin`, `memory_transaction_bytes`, `cache_line_bytes`, and optional `copy_if_non_contiguous`.

All address and size arithmetic is checked. Shapes and strides are metadata only. `fixtures/workloads.jsonl` contains deterministic matrix, reduction, and batched access requests that can be run with `cargo run --release < fixtures/workloads.jsonl`.
