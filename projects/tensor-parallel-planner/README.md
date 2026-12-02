# Tensor-Parallel Communication and Memory Planner

A standalone Rust estimator for transformer-layer tensor parallelism. It validates a strict JSON schema, estimates per-rank parameters, weight/activation/workspace memory, and ring all-reduce plus gather payload and latency across candidate degrees. It has no accelerator/runtime dependency.

Run offline tests and lint from the project directory:

```sh
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings
```

Plans are newline-delimited JSON requests; output is deterministic JSON:

```sh
cargo run --offline -- < fixtures/single-node.jsonl
cargo run --offline -- < fixtures/multi-node.jsonl
```

Layer dimensions and token counts are element counts. Parameter and activation widths are bytes per element. Topology bandwidths are bytes/second, startup latency is nanoseconds, and memory limits are bytes. `temporary_buffer_fraction` is bounded to `[0,4]`; replicated parameters are a fraction in `[0,1]`. Degrees exceeding available device count and duplicate degrees are rejected. Candidate ranks must divide attention heads and fit device memory to be feasible.

The block parameter estimate is `layer_count × (4H² + 3HI)`, excluding biases and normalization parameters. Activation memory counts input and output tensors, with the configured workspace fraction applied to that amount. Ring communication volume uses the standard `2(P−1)/P` all-reduce and `(P−1)/P` gather factors. The topology model uses intra-node rates when a candidate fits one node and inter-node rates when it spans nodes. Estimates omit overlap, contention, cache effects, and framework-specific workspaces, so use them for screening and relative comparison rather than capacity guarantees.
