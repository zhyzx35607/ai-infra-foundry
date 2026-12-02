# GPU Topology Planner

A hardware-independent, deterministic GPU shard placement planner. Inputs use JSON schema version 1. `topology` declares devices (memory capacity and NUMA node), NUMA nodes, and directed links (interpreted symmetrically for transfer estimates). `workload` declares shards and communication edges. Shards may restrict allowed devices or require a NUMA node.

The planner enumerates feasible assignments exactly and minimizes a configurable weighted sum: communication seconds, normalized spread of used device memory, and count of NUMA requirement violations. A shard's required NUMA node is a hard constraint; locality weight is reserved for future soft-affinity metadata and currently remains zero. Tie breaks are lexicographic by device assignment in shard-id order. This is intentionally an exact small-instance planner; the search is exponential in shard count.

For each cross-device edge, seconds are `bytes / effective_bandwidth + link_latency`; a missing explicit link uses conservative nominal bandwidths (250 GB/s within a NUMA node, 25 GB/s across nodes). Same-device edges cost zero. Output includes the per-edge estimate and weighted cost components. Capacity/constraint failure returns actionable shard/device messages.

Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo run --bin gpu-topology-planner -- input.json`, or `cargo run --bin gpu-topology-generate -- 123` from this directory. The generator is deterministic for a given seed.
