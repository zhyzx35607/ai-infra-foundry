# Placement Solver

Standalone deterministic planner for assigning inference workloads to heterogeneous devices.

Workload and device memory use MiB at the JSON boundary and are normalized to bytes for validation, search, and plan totals. Throughput uses requests per second and latency/deadline use milliseconds. A workload is assigned to one device. Capability requirements, per-device memory and throughput, deadlines, preferred-device transfer penalties, and pairwise co-location/separation constraints are supported.

The solver orders workloads by candidate count, then descending throughput and ID, and performs bounded depth-first search. It scores complete plans lexicographically through a scalar objective that prioritizes fewer used devices, then lower mean peak-resource utilization, lower transfer penalties, and greater minimum deadline slack. Stable input-independent tie breaking yields deterministic assignments. Infeasibility output distinguishes invalid input, per-workload impossibility, aggregate/affinity infeasibility, and exhausted search budgets.

```sh
cargo run --manifest-path projects/placement-solver/Cargo.toml -- --input projects/placement-solver/fixtures/feasible.json
cargo run --manifest-path projects/placement-solver/Cargo.toml -- --input projects/placement-solver/fixtures/infeasible.json
```

The same JSON can be sent on standard input. Set `search.max_nodes` to bound explored search nodes. A plan includes each decision's fit/deadline explanation and recomputable per-device byte and throughput totals.
