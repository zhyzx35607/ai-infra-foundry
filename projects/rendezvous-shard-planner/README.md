# Rendezvous Shard Planner

This Rust crate assigns keys to healthy nodes with deterministic weighted rendezvous hashing. Its CLI compares a fixed seeded workload before and after node additions, removals, or weight changes. Both placement modes report per-node load; capacity-aware mode respects each node's capacity and accepts an explicit per-node overload allowance.

## Run

```sh
cargo run --manifest-path projects/rendezvous-shard-planner/Cargo.toml --offline -- \
  --keys 10000 --seed 42 --scenario all --mode rendezvous
```

The command writes one JSON document to standard output. The default output contains movement counts and ratio, moved key IDs, before/after loads, overload counts, and repeatability checks. Add `--include-assignments` to include the full key-to-node maps. Select one change with `--scenario add-node`, `remove-node`, or `weight-change`; `--scenario all` is the default. Use `--mode capacity --overload-limit N` to bound overload on each node. The synthetic key set is generated from `--seed`, which is also supplied to the placement engine.

## Library

`Node::new(id, weight, capacity, healthy)` constructs a node. Weights must be finite and positive, node IDs must be unique, and unhealthy nodes are excluded from placement.

- `place_unbounded(keys, nodes, seed)` ranks every healthy node by weighted rendezvous score and selects the best one.
- `place_capacity_aware(keys, nodes, seed, overload_limit_per_node)` prefers the best-ranked node with remaining capacity. It only reports overload up to the configured allowance per node.
- `compare(before, after)` reports changed assignments and the movement ratio for keys present in both placements, with added and removed key counts reported separately.

Both placement functions return stable key assignments and per-node load summaries. The project has no third-party dependencies.
