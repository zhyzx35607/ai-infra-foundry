# Kernel fusion planner

This Rust crate accepts a bounded tensor DAG as JSON and enumerates connected fusion groups up to `max_group_size` (2–8). Graphs support at most 64 operators and 128 tensors. Operators declare side effects, fusibility, an optional shared `fusion_group` constraint, and scratch requirements. Tensor producers must precede consumers in the operator list. Graph outputs identify observable boundary tensors.

Traffic counts every input read and output write. A tensor read or written within one fusion group is treated as on-chip and omitted from external traffic. An intermediate with consumers outside a proposed group makes that candidate illegal. Side effects, incompatible fusion groups, graph output crossings, and scratch-capacity violations are reported with a rejection explanation.

The cost model reports external traffic bytes, summed scratch bytes for fused operators, and launch count. `launch_overhead_bytes` converts each launch into a byte-equivalent score. Policies are `min_traffic`, `min_launches`, and `balanced`, where balanced adds traffic, launch cost, and temporary storage. Legal candidates and rejected candidates are listed separately, with rejection explanations and per-candidate estimates. Ranking is deterministic.

Run with JSON from stdin or a file:

```sh
cargo run --manifest-path projects/kernel-fusion-planner/Cargo.toml -- --input projects/kernel-fusion-planner/examples/branched.json
cargo run --manifest-path projects/kernel-fusion-planner/Cargo.toml -- --input projects/kernel-fusion-planner/examples/branched.json --compare-policies
```

The comparison command emits a plan for every policy in stable key order.
