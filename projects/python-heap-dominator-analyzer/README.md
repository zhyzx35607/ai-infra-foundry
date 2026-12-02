# Python Heap Dominator Analyzer

A bounded Rust library and CLI for analyzing versioned Python heap snapshots without a live profiler. Input is JSON with `schema_version: 1`, a `roots` array of object IDs, and an `objects` array; each object has an `id`, unsigned byte `size`, and optional `references` array of IDs.

The analyzer validates all IDs and enforces node and edge limits, computes root reachability and immediate dominators using iterative graph walks and Lengauer–Tarjan, sums retained sizes through the dominator tree, lists unreachable objects, and emits deterministic top retainers with dominator paths from roots. Traversal order, object reports, and tie breaking are stable by ID. Sizes and aggregate retained bytes use saturating `u64` arithmetic.

```sh
cargo test --manifest-path projects/python-heap-dominator-analyzer/Cargo.toml --offline
cargo clippy --manifest-path projects/python-heap-dominator-analyzer/Cargo.toml --all-targets --offline -- -D warnings
cargo run --manifest-path projects/python-heap-dominator-analyzer/Cargo.toml --offline -- fixture diamond /tmp/diamond.json
cargo run --manifest-path projects/python-heap-dominator-analyzer/Cargo.toml --offline -- analyze /tmp/diamond.json
cargo run --manifest-path projects/python-heap-dominator-analyzer/Cargo.toml --offline -- benchmark 42 100000 3
```

`analyze -` reads JSON from standard input. Analyze options include `--max-nodes`, `--max-edges`, `--top`, and `--max-paths`. Fixture kinds are `chain`, `diamond`, `cycle`, and `disconnected`. The seeded benchmark reports elapsed milliseconds, reachable-node peak, and edge peak; elapsed time naturally varies between executions while the seeded graph and peak dimensions are deterministic.
