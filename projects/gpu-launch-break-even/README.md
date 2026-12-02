# GPU launch break-even analyzer

A deterministic analytical estimator for launch, synchronization, roofline compute/memory time, batching, and fusion overhead. Scenario JSON declares a device and ordered operation graphs. Each op provides element count, FLOPs and bytes per element, optional sync count, fusion eligibility with its successor, fusion extra bytes, and a fused register occupancy penalty. Costs use microseconds, TFLOP/s and GB/s. Compute and memory overlap by taking their maximum; launch and synchronization are then added.

```sh
cargo run --offline --manifest-path projects/gpu-launch-break-even/Cargo.toml -- analyze projects/gpu-launch-break-even/fixtures/scenarios.json
cargo run --offline --manifest-path projects/gpu-launch-break-even/Cargo.toml -- generate 42 100 16 generated.json
cargo run --offline --manifest-path projects/gpu-launch-break-even/Cargo.toml -- bench 42 10000 32
```

`analyze` accepts an optional JSON config with `occupancy_penalty` in `[0,1)` and positive `batch_size` (default 1). Output contains per-strategy estimates, recommendation, explicit model assumptions, and launch/fusion sensitivity totals. Fusion keeps declared per-op traffic and adds `fusion_extra_bytes`; this conservative model does not silently assume intermediate elimination. Batching models independent repetitions of the graph: aggregate work scales with batch size while launches are amortized across the batch; recommendations compare per-item latency.
