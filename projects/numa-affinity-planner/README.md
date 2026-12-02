# NUMA Affinity Planner

A deterministic JSON planner for assigning worker threads to CPUs and NUMA nodes. It supports `locality_first` and `balanced_load` strategies, optional preferred-node locality, hard CPU pins and allowed CPU sets, plus best-effort isolation.

## Input

```json
{
  "schema_version": 1,
  "strategy": "locality_first",
  "remote_memory_penalty": 2,
  "topology": {"nodes": [{"id": 0, "memory_bytes": 1073741824, "cpus": [0, 1]}]},
  "workers": [{"id": "worker-0", "weight": 4, "memory_bytes": 1048576, "preferred_node": 0}]
}
```

`pinned_cpu`, `allowed_cpus`, `preferred_node`, `isolated`, and `remote_memory_penalty` are optional. CPU identifiers must occur in exactly one node, and all affinity references must name topology CPUs. Empty nodes are valid. Worker weight must be positive. Topology is limited to 256 nodes and 65,536 CPUs, and worker count to 100,000.

Run `cargo run --release -- [input.json]`. With no file argument, input is read from stdin. Output JSON includes assignments, per-node loads, cross-node memory bytes and penalty, max-minus-min node load imbalance, and unsatisfied constraints. `load` in an assignment is the worker's demand contribution.
