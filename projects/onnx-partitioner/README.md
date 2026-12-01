# ONNX Partitioner

A standalone deterministic planner for assigning normalized ONNX graph nodes to heterogeneous providers. It reads graph structure and declared byte estimates only; it never opens model weights or executes operators.

## Input format

The bounded JSON input describes providers and nodes. Inputs/outputs are tensor names, and a tensor with a known producer induces an edge. `tensor_sizes` supplies transfer sizes (missing entries count as zero). Provider `supported_ops` are hard constraints, `memory_budget_bytes` limits the sum of assigned node working-set estimates, and `op_costs` provides relative execution costs (default 1). `transfer_cost_per_byte` converts cut tensor bytes into relative cost. Costs are unsigned integers and overflow is rejected.

```json
{
  "providers": [
    {"name":"cpu", "memory_budget_bytes":4096, "supported_ops":["Add","MatMul"], "op_costs":{"MatMul":8}},
    {"name":"gpu", "memory_budget_bytes":2048, "supported_ops":["MatMul"], "op_costs":{"MatMul":1}}
  ],
  "tensor_sizes":{"hidden":1024}, "transfer_cost_per_byte":2,
  "nodes":[
    {"id":"project", "op":"MatMul", "inputs":["input"], "outputs":["hidden"], "memory_bytes":512},
    {"id":"bias", "op":"Add", "inputs":["hidden","bias_init"], "outputs":["output"], "memory_bytes":128}
  ]
}
```

The parser rejects unknown fields, duplicate node/provider names and tensor producers, graph cycles, malformed JSON, input files over 8 MiB, graphs over 50,000 nodes or 200,000 produced-tensor edges, and infeasible placement. Initializers and graph inputs without node producers do not create placement edges. Memory estimates represent per-node resident requirements; shared allocations are not deduplicated.

## Use

```sh
cargo run --manifest-path projects/onnx-partitioner/Cargo.toml -- plan --input projects/onnx-partitioner/fixtures/branch.json
```

The JSON plan lists node assignments and placement reasons, per-provider estimated memory, every cross-provider tensor edge with its cost, and compute/transfer/total estimates. Placement uses deterministic topological greedy assignment followed by up to four coordinate-improvement passes. It is a heuristic, not a global optimum or latency prediction. Run `python3 projects/onnx-partitioner/benches/compare_strategies.py` for the seeded strategy comparison.

## Verification

```sh
cargo test --manifest-path projects/onnx-partitioner/Cargo.toml
cargo clippy --manifest-path projects/onnx-partitioner/Cargo.toml --all-targets -- -D warnings
```
