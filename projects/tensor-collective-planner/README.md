# Tensor Collective Planner

A hardware-independent Rust CLI for comparing ring and tree implementations of tensor collectives. It estimates latency and bandwidth costs from a declared accelerator topology, finds routes over links, reports link load, and explains operations that cannot be routed. Estimates are analytical planning signals; they do not replace measurements on a target system.

## Input and limits

Inputs are versioned JSON (`version: 1`) describing devices, directed links, and operations. Each operation names its collective (`all_reduce`, `all_gather`, or `reduce_scatter`), tensor size in bytes, and participating device IDs. Each link supplies bandwidth in bytes per second and latency in microseconds. The CLI validates identifiers, positive finite link rates, operation sizes, and documented implementation bounds before planning.

See [`fixtures/synthetic.json`](fixtures/synthetic.json) for a compact example. It includes small and large collectives over a fast local fabric joined by a slower link, plus an isolated-device case that must produce an explicit infeasibility diagnostic.

## Run

```sh
cargo run --offline --manifest-path projects/tensor-collective-planner/Cargo.toml -- projects/tensor-collective-planner/fixtures/synthetic.json
```

The command emits deterministic JSON to standard output. It evaluates both algorithms and selects the lowest estimated-cost feasible candidate for each operation. Use `--help` for the supported CLI options.

## Verify

```sh
cargo test --manifest-path projects/tensor-collective-planner/Cargo.toml --offline
cargo clippy --manifest-path projects/tensor-collective-planner/Cargo.toml --all-targets --offline -- -D warnings
```

The planner assumes links are independent full-duplex resources and models collective phases analytically. It does not model compute time, contention from unrelated jobs, protocol overhead, or adaptive congestion; link loads expose the principal bottlenecks under the supplied topology.
