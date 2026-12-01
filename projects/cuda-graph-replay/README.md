# CUDA graph replay simulator

Capture-free deterministic simulator for version-1 JSON workloads. Nodes carry execution cost, a shape key and dependency IDs; validation rejects unknown schema versions, invalid costs, missing dependencies and cycles. Costs are additive across DAG nodes (dependency edges validate legal ordering but do not model overlap).

Run `cargo run --manifest-path projects/cuda-graph-replay/Cargo.toml -- generate 42` to emit a seeded workload. Pipe one workload JSON object per line to the binary for JSONL scenario summaries. Strategies compare eager launch cost, one captured graph, and one captured variant per distinct shape key. Instantiation and update costs are explicit; break-even reports the minimum replay count at which setup is amortized against eager launches.
