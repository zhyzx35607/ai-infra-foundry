# KV-cache quantization planner

Standalone estimator for dense decoder KV-cache storage. `estimate` accepts a JSON `Input` with model workload and hardware capacity. `cargo run --locked -- estimate --input fixtures/int4.json` emits a deterministic JSON report; omit `--input` to read stdin. `cargo run --locked -- sweep --seed 42 --cases 100` emits a repeatable seeded set of workload estimates.

The cache holds key and value tensors across layers and batch items. Sequence allocations are rounded to `block_tokens`; sub-16-bit precisions include four bytes of scale and zero-point metadata per quantization group. The error proxy is normalized MSE: 0 for FP32, small rounding proxies for FP16/BF16 and representative fixed values for INT8/INT4. These are format-level comparison assumptions, not calibrated or measured model error. The planner omits allocator headers, fragmentation beyond sequence block rounding, cross-request block sharing, and quantization kernel-specific packing.

Supported precision names are `fp32`, `fp16`, `bf16`, `int8`, and `int4`. All size arithmetic is checked; malformed dimensions and reserved memory beyond hardware capacity are rejected.
