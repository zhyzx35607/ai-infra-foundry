# ONNX Graph Partitioner

Offline deterministic planner for ONNX-style operator graphs. Input is bounded JSON metadata, so planning does not load model weights or execute operators.

## Input

Define available `devices`, graph `nodes`, tensor `shape` metadata, and `transfer_cost_per_byte`. Each node can specify `compute` work units, `workspace_bytes`, and an optional exact device `affinity`. Each device supplies a `memory_limit_bytes`, supported operator names, and optional per-op `compute_costs`. Missing tensor shapes have zero boundary bytes. Tensor sizes use checked multiplication of dimensions by `element_bytes`, defaulting to four.

The parser rejects unknown fields, duplicate device/node/tensor producers, empty identifiers, invalid element widths, cycles, shape overflow, files above 8 MiB, graphs above 50,000 nodes, and more than 200,000 produced tensor edges.

## Plans

```sh
cargo run --manifest-path projects/onnx-graph-partitioner/Cargo.toml -- plan --input projects/onnx-graph-partitioner/fixtures/chain.json
```

The CLI ranks contiguous and affinity-aware deterministic plans by feasibility, estimated total cost, and strategy name. Output reports assignments and their placement reasons, every cross-device tensor boundary, compute and transfer estimates, peak live intermediate plus workspace memory per device, and explicit violations. The two strategies are deterministic heuristics, not globally optimal placement or runtime latency estimates.

## Verification

```sh
cargo test --manifest-path projects/onnx-graph-partitioner/Cargo.toml --offline
cargo clippy --manifest-path projects/onnx-graph-partitioner/Cargo.toml --all-targets --offline -- -D warnings
```
