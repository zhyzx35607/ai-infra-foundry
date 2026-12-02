# GPU host-device transfer planner

The planner compares pageable staging, pinned transfers, batching, and reusable pinned-buffer pools with a deterministic analytical model. It validates a versioned JSON workload and reports link volume, launch and synchronization overhead, staging cost, estimated serialized latency, and pool footprint. It does not require a GPU.

```sh
cargo test --offline --manifest-path projects/gpu-transfer-planner/Cargo.toml
cargo run --offline --manifest-path projects/gpu-transfer-planner/Cargo.toml -- analyze projects/gpu-transfer-planner/fixtures/scenario.json projects/gpu-transfer-planner/fixtures/search.json
cargo fmt --manifest-path projects/gpu-transfer-planner/Cargo.toml -- --check
cargo clippy --offline --manifest-path projects/gpu-transfer-planner/Cargo.toml --all-targets -- -D warnings
```

Scenario transfer sizes and pool budgets are bytes. Alignment and reuse intervals must be positive. `direction` is `host_to_device`, `device_to_host`, or `bidirectional`. For pageable memory, staging time is modeled as an additional serialized host copy. The configured effective bandwidth is applied to total directional link volume. Each transfer carries its own synchronization-point count. Buffer footprint is aligned size multiplied by the number of resident buffers, capped by the lesser of batch size and reuse interval when reuse is disabled, or one buffer per transfer when reuse is enabled. Pool candidates exceeding the configured memory budget are retained and marked infeasible.

Search candidates are emitted in deterministic order with a configurable upper bound. Cost rates are assumptions supplied by the scenario and should be calibrated for the target runtime and topology.
