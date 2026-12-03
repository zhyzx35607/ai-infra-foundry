# KV-cache quantization planner

This standalone Rust estimator compares dense decoder KV-cache storage across model dimensions, sequence lengths, batch sizes, allocation blocks, quantization groups, and storage precisions. It reports deterministic JSON and includes a seeded workload sweep.

Run an estimate from a fixture or standard input:

```sh
cargo run --locked --manifest-path projects/kv-cache-quantization-planner/Cargo.toml -- estimate --input projects/kv-cache-quantization-planner/fixtures/int4.json
cat projects/kv-cache-quantization-planner/fixtures/fp16.json | cargo run --locked --manifest-path projects/kv-cache-quantization-planner/Cargo.toml -- estimate
```

Run the reproducible parameter sweep:

```sh
cargo run --locked --manifest-path projects/kv-cache-quantization-planner/Cargo.toml -- sweep --seed 42 --cases 100
```

## Input

`workload` requires positive `layers`, `batch`, `sequence`, `kv_heads`, and `head_dim` values. `precision` accepts `fp32`, `fp16`, `bf16`, `int8`, or `int4`. `block_tokens` defaults to 16 and `quant_group_size` defaults to 64. The hardware input requires positive `capacity_bytes`; `reserved_bytes` defaults to zero and cannot exceed capacity.

An optional top-level `error_proxy` object overrides the normalized MSE assumptions by format. Any field omitted from the object uses its default, and the whole object may be omitted. For example:

```json
{
  "workload": {
    "layers": 32,
    "batch": 4,
    "sequence": 4096,
    "kv_heads": 8,
    "head_dim": 128,
    "precision": "int4"
  },
  "hardware": { "capacity_bytes": 17179869184 },
  "error_proxy": { "int4_normalized_mse": 0.03 }
}
```

## Accounting and assumptions

The payload counts both key and value vectors for every layer, batch item, sequence token, and KV head. Logical bytes represent the requested sequence. Allocated payload rounds token counts up to complete blocks for every batch item. `block_waste_bytes` is the difference between allocated and logical payload. `metadata_bytes` covers quantization groups in allocated token slots, with groups restarted for each key/value, layer, batch item, token, and KV-head vector. A final partial head-dimension group still has one metadata record.

INT8 and INT4 groups use one FP32 scale and one FP32 zero point, eight metadata bytes per group. Other formats have no quantization metadata. Each head vector is byte-aligned, including a partial final byte for odd-sized INT4 vectors. The model omits allocator headers, alignment beyond vector byte boundaries, cross-request block sharing, and kernel-specific layouts. `allocated_bytes_per_request` divides the total by batch size. `next_token_growth_bytes` is zero when the next token fits in the current block and otherwise reports the allocation of the next full block, including metadata.

The defaults are format-level normalized MSE comparison proxies: FP32 0, FP16 0.00000003, BF16 0.0000003, INT8 0.0013, and INT4 0.021. `normalized_rmse_proxy` is the square root of normalized MSE. These assumptions are configurable and are not measured model or task error. Calibration, outliers, and implementation-specific quantization behavior are outside this estimate. The FP16 baseline uses the same block allocation and no quantization metadata.

All byte arithmetic is checked. Invalid dimensions, unsupported precision names, invalid proxy values, capacity inconsistencies, and arithmetic overflow return an error. Output fields and assumptions are serialized in stable struct order for repeatable JSON.
