# Incremental Build Dependency Invalidation Planner

Reads a bounded JSON graph and a set of changed node IDs from stdin, then emits a deterministic JSON rebuild plan. Dependencies point from prerequisite to dependent; `source`, `generated`, `configuration`, and `order_only` are accepted edge kinds. `source`, `target`, and `generated` are node kinds. A generated node may declare unique output names. Generated dependencies must point to generated nodes.

The plan includes all affected `target` and `generated` nodes, every dependency path from the changed nodes, and parallel-ready layers in dependency order. Missing nodes, invalid generated edges, duplicate identifiers, graph limits, and cycles produce a nonzero exit with a deterministic diagnostic on stderr.

```sh
cargo run --offline --manifest-path projects/incremental-build-planner/Cargo.toml < request.json
cargo test --offline --manifest-path projects/incremental-build-planner/Cargo.toml
cargo clippy --offline --manifest-path projects/incremental-build-planner/Cargo.toml --all-targets -- -D warnings
```
