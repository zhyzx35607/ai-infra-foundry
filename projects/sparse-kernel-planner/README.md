# Sparse Tensor Kernel Cost and Dispatch Planner

A standalone Rust estimator for COO and CSR SpMV/SpMM workloads. It models index and value traffic, dense operands, output traffic, useful multiply-add FLOPs, launch latency, row-length skew, allocation limits, and candidate strategy heuristics. It does not require a GPU runtime.

Run a JSONL replay with:

```sh
cargo run --manifest-path projects/sparse-kernel-planner/Cargo.toml -- < projects/sparse-kernel-planner/fixtures/seeded.jsonl
```

Each nonempty input line is one strict workload JSON object. The single output JSON document contains per-case candidate costs, feasibility, selected strategy, assumptions, confidence, rationale, and aggregate latency. Invalid JSON or invalid workload fields stop the replay with a line-numbered error.

Costs are estimates, not calibrated predictions. Strategy multipliers are transparent heuristics. Input/output bytes are counted once, launch and arithmetic costs are modeled directly, and cache reuse, contention, compiler effects, and device-specific scheduling are omitted. The confidence field is a diagnostic based on sparsity and row-length skew.
