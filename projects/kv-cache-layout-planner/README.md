# KV-cache layout and capacity planner

Standalone, deterministic Rust CLI for sizing KV-cache pages and estimating per-rank sequence capacity. It accounts for grouped-query attention (`kv_heads`), even tensor and pipeline sharding, cache quantization, scale groups, per-page metadata, 256-byte page alignment, reserved memory, and a fractional fragmentation reserve (encoded exactly as `{ "numerator": 1, "denominator": 20 }`). Page allocation rounds sequence lengths upward to whole pages, so reported allocated sequence memory includes the unused tail of the last page.

Input JSON requires `model` dimensions and `memory_budget_bytes`; other fields have documented defaults in the schema: fp16, no quantization, 16-token pages, 128-element quantization groups, one-way parallelism, no reserves, and 2048 sequence tokens. Quantized scales are enabled by `scale_bytes_per_group` (normally 4); set `metadata_bytes_per_page` for format-specific page metadata. Budgets and all output byte quantities are per worker/rank after sharding. The planner rejects invalid divisibility, zero values, invalid fractions, and checked arithmetic overflow.

```sh
cargo run --manifest-path projects/kv-cache-layout-planner/Cargo.toml -- plan --input projects/kv-cache-layout-planner/configs/llama-70b-gqa.json
cargo run --manifest-path projects/kv-cache-layout-planner/Cargo.toml -- sweep --input projects/kv-cache-layout-planner/configs/llama-70b-gqa.json --page-tokens 16,32,64 --quantizations int4,int8
cat input.json | cargo run --manifest-path projects/kv-cache-layout-planner/Cargo.toml -- plan
```
