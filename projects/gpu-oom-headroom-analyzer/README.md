# GPU OOM Headroom Analyzer

A deterministic Rust planner for estimating simultaneous inference memory use per device and exploring workload concurrency limits.

## Input

The JSON document has `devices` and `workloads` arrays. Capacities and memory quantities are bytes. Each device's `allocator_reserve_fraction` reserves that fraction of physical capacity for allocator fragmentation and runtime variation. Tensor `precision` accepts `fp32`, `fp16`, `bf16`, `fp8`, `int8`, and packed `int4`. Request activations are calculated from `(input_tokens + output_tokens) × batch_size × activation_bytes_per_token`. Workspace applies to every concurrent request. Tensor weights persist once per declared workload placement.

```json
{
  "devices": [{"id":"gpu0","capacity_bytes":17179869184,"allocator_reserve_fraction":0.08}],
  "workloads": [{
    "id":"chat","concurrency":4,
    "model_tensors":[{"id":"weights","device_id":"gpu0","elements":3500000000,"precision":"fp16"}],
    "request_shape":{"batch_size":1,"input_tokens":2048,"output_tokens":512,"activation_bytes_per_token":1048576,"workspace_bytes_per_request":536870912}
  }]
}
```

## Run

```sh
cargo run --manifest-path projects/gpu-oom-headroom-analyzer/Cargo.toml --offline -- projects/gpu-oom-headroom-analyzer/fixtures/mixed-workloads.json
```

Output is deterministic JSON with a default-concurrency estimate and bounded scenario analysis. Each device includes persistent, request-scaled, workspace, and allocator-reserve bytes, peak usage, signed headroom, safety, and the largest component. Scenario results describe the concurrency vector, limiting component, and any device capacity shortfall.
