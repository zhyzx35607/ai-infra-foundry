# tensor-rewrite-vm

`tensor-rewrite-vm` is an independent Rust crate for compiling bounded float32 tensor DAGs into an allocation-aware CPU interpreter. The graph format supports named inputs and constants, broadcasting add and multiply, reshape, transpose, sum reduction, and rank-two matrix multiplication.

## Graph format

Values are row-major `f32` tensors. References must name inputs, constants, or earlier nodes. Shapes use JSON integer dimensions. Broadcasting aligns dimensions from the right and accepts equal dimensions or a dimension of one. Reshape preserves the flattened value order. Transpose `axes` maps each output axis to an input axis. Reduction `axes` contains unique input axes. Empty reduction axes preserve the input tensor. Matrix multiplication accepts two rank-two operands.

```json
{
  "inputs": [
    {"name": "x", "shape": [2, 3]},
    {"name": "bias", "shape": [3]}
  ],
  "constants": [
    {"name": "scale", "shape": [], "data": [0.5]}
  ],
  "nodes": [
    {"id": "sum", "op": "add", "lhs": "x", "rhs": "bias"},
    {"id": "out", "op": "mul", "lhs": "sum", "rhs": "scale"}
  ],
  "outputs": ["out"]
}
```

The validator checks names, topological references, ranks, dimensions, element counts, exact constant lengths, broadcast compatibility, reshape element counts, transpose permutations, reduction axes, matrix dimensions, and an aggregate limit of `2^27` scalar work units before execution.

## CLI

Run commands from this crate directory.

```sh
cargo run --release -- compile fixtures/fusion.json
cargo run --release -- run fixtures/fusion.json --seed 48
cargo run --release -- bench fixtures/buffer-reuse.json --seed 48 --iterations 1000
cargo run --release -- verify --seed 48 --graphs 500
```

`compile` prints inferred shapes, the rewritten graph, and optimization decisions. `run` generates deterministic input tensors from the seed and prints optimized outputs, peak live bytes, dispatch count, intermediate buffer allocations, and rewrites. `bench` checks seeded reference/optimized equivalence before timing both interpreters, then reports per-execution time, dispatches, peak live bytes, intermediate buffers, buffer reuses, and compiler decisions without dumping tensor data. Each timed call includes graph validation and command planning. Timing varies by host; the counters and decisions are deterministic. `verify` compares the optimized interpreter with the unfused reference interpreter using absolute and relative tolerances of `1e-5`. It also checks incompatible-shape rejection and requires the fixed fusion fixture to reduce both dispatches and intermediate allocations.

Optimization performs bounded float32 constant folding, common-subexpression elimination, and exact identity removal for no-op reshape, identity transpose, and empty-axis reduction. Numeric identities such as adding zero or multiplying by one are retained. Elementwise chains with single-use intermediates compile to stack bytecode evaluated in one scalar loop. Other nodes execute as separate kernels. Scratch buffers are assigned by last-use intervals and reused when a prior value is no longer live.

The reference interpreter retains the operator-by-operator execution path. Both interpreters use row-major sum order and a separate float32 multiply followed by addition for reduction and matrix multiplication.
