# GPU memory planner

This crate derives tensor live intervals from a dependency DAG, then assigns aligned byte ranges using deterministic first-fit placement. Inputs are one JSON object per line. Each input can contain a workload directly or under `workload`. Set `capacity_sweep` to an ordered array of capacities to evaluate the same graph at several device sizes.

Workloads contain `capacity_bytes`, `operations` and `tensors`. Operations have unique IDs and optional `depends_on` IDs. Tensors have `id`, positive `bytes`, power-of-two `alignment`, `produced_by`, optional `consumed_by`, optional `persistent` and optional symmetric `may_alias` IDs. Persistent tensors remain live through the schedule. Ready operations are ordered by ID to provide deterministic positions. A tensor's interval includes its producer and final consumer.

```sh
cargo run --manifest-path projects/gpu-memory-planner/Cargo.toml < projects/gpu-memory-planner/examples/feasible.jsonl
```

Output includes deterministic intervals, per-tensor offsets, peak simultaneously live bytes, address-space fragmentation and capacity failures. Aliasing is accepted only when both tensors permit it and the target interval contains the alias interval.
