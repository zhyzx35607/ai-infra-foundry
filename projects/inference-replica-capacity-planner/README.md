# Inference Replica Capacity Planner

A deterministic Rust CLI that generates seeded, interval-based inference demand and greedily assigns requests to replicas while enforcing request throughput, prefill token throughput, decode token throughput, KV memory, utilization, and base-latency constraints. The planner reports baseline capacity and one scenario for loss of each failure domain.

## Run

```sh
cargo run --offline --manifest-path projects/inference-replica-capacity-planner/Cargo.toml -- projects/inference-replica-capacity-planner/examples/baseline.json
```

The JSON configuration contains a seed, duration and interval, arrival rate, fixed or inclusive uniform prompt/output token distributions, replica capacities, and hard constraints. Output includes the generated trace, per-interval per-replica allocations, unmet demand, constraint explanations, saturation, spare request throughput, and feasibility for baseline and each failure-domain loss.

Token-distribution maximum fields currently document intended workload bounds. Requests exceeding configured maximum prompt or output token values are infeasible and the planner reports remaining demand. Replica latency is a fixed service-latency estimate, so this is a capacity planner rather than a queueing-tail latency simulator.
