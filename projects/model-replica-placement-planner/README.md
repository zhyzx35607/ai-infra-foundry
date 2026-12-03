# Model Replica Placement Planner

This crate plans model replicas across heterogeneous accelerator nodes using a deterministic, bounded search. It checks each accelerator's usable memory after its explicit reserve, optionally limits the number of replicas in each node, rack, or zone, and reports when no layout satisfies the constraints. Feasible layouts are ranked by replica balance, estimated synchronization traffic cost, and failure-domain spread.

## Run

```sh
cargo run --offline --manifest-path projects/model-replica-placement-planner/Cargo.toml -- \
  --config projects/model-replica-placement-planner/fixtures/feasible.json
```

Add `--output PATH` to write the JSON report to a file. The report includes the selected layout when one is feasible, rejected placement constraints, and deterministic ranked alternatives. `constraints.alternatives` sets the number of additional layouts returned after the selection. The `fixtures` directory also has memory-infeasible and failure-domain-constrained inputs for checking diagnostic behavior.

## Input

All memory and traffic quantities are integer bytes. A replica requires the sum of `weights_bytes`, `kv_cache_bytes_per_replica`, and `runtime_overhead_bytes_per_replica`. An accelerator is eligible only if its memory minus `reserved_bytes` can hold that full per-replica requirement. Each accelerator is a placement slot attached to a node; nodes refer to rack failure domains, and racks refer to zone parents.

`failure_domains` form a parent-linked hierarchy. Zone entries have no parent; rack entries name their containing zone. `constraints.separation.level` selects the domain level where `max_replicas_per_domain` applies. The `node` level uses node IDs directly. The planner validates references and domain hierarchy before searching.

`sync_bytes_per_second_per_replica_pair` estimates communication between every pair of placed replicas. Each `network_links` entry describes an undirected physical link; the planner finds a lowest-cost route through the supplied graph and uses its bottleneck bandwidth. Missing routes make a layout infeasible when replicas need to communicate. `max_search_states` bounds explored partial layouts, and `alternatives` controls how many ranked feasible layouts are returned.

An input has this shape (see the complete fixtures for runnable examples):

```json
{
  "model": {
    "id": "example-model",
    "replicas": 2,
    "weights_bytes": 51539607552,
    "kv_cache_bytes_per_replica": 8589934592,
    "runtime_overhead_bytes_per_replica": 4294967296,
    "sync_bytes_per_second_per_replica_pair": 1073741824
  },
  "failure_domains": [
    {"id": "zone-a", "level": "zone", "parent_id": null},
    {"id": "rack-a1", "level": "rack", "parent_id": "zone-a"}
  ],
  "nodes": [{"id": "node-a", "failure_domain_id": "rack-a1"}],
  "accelerators": [{
    "id": "gpu-a", "accelerator_type": "H100", "node_id": "node-a",
    "memory_bytes": 85899345920, "reserved_bytes": 8589934592
  }],
  "network_links": [],
  "constraints": {
    "separation": {"level": "rack", "max_replicas_per_domain": 1},
    "max_search_states": 10000,
    "alternatives": 5
  }
}
```

The planner is an estimate, not a runtime scheduler: it treats the supplied memory requirements, pairwise synchronization rate, link bandwidth, and link cost as representative inputs. It does not infer accelerator compatibility or network connections that are absent from the input.

## Check

```sh
cargo test --manifest-path projects/model-replica-placement-planner/Cargo.toml --offline
cargo clippy --manifest-path projects/model-replica-placement-planner/Cargo.toml --all-targets --offline -- -D warnings
```
