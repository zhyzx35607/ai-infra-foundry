# GPU Memory Admission Planner

Standalone, offline planner for deterministic GPU-memory admission of inference replicas. The estimator accounts for model weights, paged KV cache, per-replica workspace, per-device overhead, and a device safety margin. It does not query GPU hardware.

## Input schema version 1

Requests are one JSON object. `schema_version` must be `1`. `operation` is `plan` or `capacity_sweep`. A device has a unique `id`, total `memory_bytes`, optional `overhead_bytes`, and optional `safety_margin_bytes`. A replica has a unique `id`, a `model`, positive `concurrency`, positive `max_sequence_length`, positive `kv_block_tokens`, and `workspace_bytes`. A model requires `weights_bytes`, `layers`, `kv_heads`, `head_dimension`, and `cache_precision`, one of `fp16`, `bf16`, `fp32`, or `int8`.

KV bytes are calculated as `layers × 2 × kv_heads × head_dimension × rounded_sequence_tokens × bytes_per_element × concurrency`. Sequence length rounds up to a whole KV block. Weight, KV, and workspace totals use checked 64-bit arithmetic. Missing dimensions fail deserialization, zero or unsupported configurations return explicit diagnostics, and arithmetic overflow is an error.

Replicas are placed largest-estimate first, with replica ID as the tie-breaker. Devices are considered by ID and each replica is placed on the first device with sufficient remaining usable memory. This stable best-fit-by-size policy emits per-device allocation and utilization, component estimates, binding device, and explicit rejection reasons.

Capacity sweep requires exactly one device and uses `capacity_sweep_bytes` as the tested total-memory values. Overhead and margin are preserved across cases. Sweep capacities are sorted and deduplicated for stable comparisons.

## Run

```sh
cargo run --manifest-path projects/gpu-memory-admission-planner/Cargo.toml < projects/gpu-memory-admission-planner/fixtures/feasible.json
cargo test --manifest-path projects/gpu-memory-admission-planner/Cargo.toml
cargo clippy --manifest-path projects/gpu-memory-admission-planner/Cargo.toml --all-targets -- -D warnings
```

Fixture JSON can be used directly as CLI input. Output is pretty-printed JSON. Invalid input exits with status 2 and a diagnostic on stderr.
