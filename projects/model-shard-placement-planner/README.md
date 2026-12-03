# Model Shard Placement Planner

Deterministic Rust planner for assigning model shards and replicas to heterogeneous devices. The JSON CLI reads a file or stdin and compares `balanced`, `bandwidth`, and `affinity` placements.

Run `cargo run --release -- fixtures/feasible.json`. Use `-` or omit the path to read stdin. The CLI emits JSON containing each shard's primary and replica devices, device memory headroom, failure-domain coverage, per-link traffic and utilization, estimated total inter-node traffic, communication cost, search work, and diagnostics.

## Input

The top-level object contains `devices`, `links`, `shards`, and optional `constraints`. Unknown fields are rejected. The input is limited to 128 devices, 1024 shards, 4096 links, and 1 MiB of JSON.

- A device requires `id` and `memory_bytes`. `reserved_bytes` defaults to zero. `failure_domain` is an optional domain label such as a host, rack, or zone. Devices without a label share one unspecified domain, so they do not count as independent failures. Output represents that domain as `null` in `covered_failure_domains`.
- A link requires distinct device IDs `a` and `b`, plus positive `bandwidth_bytes_per_second`. `latency_micros` defaults to zero. Links are undirected and must be unique.
- A shard requires `id` and `size_bytes`. `replicas` and `min_failure_domains` default to one. `communicate_bytes_per_second` defaults to zero. `allowed_devices` optionally limits placement candidates.
- `constraints.min_free_bytes` reserves additional device headroom. `connected_replicas` requires each replica set to fit within one connected topology component. `colocate` requires listed shards to use the same full device set. `separate` requires their device sets to be disjoint.
- `constraints.seed` defaults to zero and controls stable tie-breaking. `max_search_nodes` optionally lowers the bounded search limit, up to 2,000,000 branch visits.
- `constraints.communication_cost.bandwidth_cost_scale` defaults to 1,000,000,000,000 and `latency_cost_weight` defaults to one. They weight route selection using `max(1, scale / link bandwidth) + latency * weight`. `enforce_link_bandwidth` defaults to true and can be disabled for what-if cost comparisons.

Validation bounds the worst-case communication estimate to the supported `u128` range, while JSON output preserves those large integer values exactly.

Memory capacity is `memory_bytes - reserved_bytes - min_free_bytes`. Each copy uses a distinct device. A shard's replica set must cover at least `min_failure_domains` distinct labels. The output reports covered domains and `tolerated_domain_failures`, calculated as covered domains minus the required minimum.

The traffic model sends each shard's communication rate from its primary replica to each additional replica. It estimates each pair of shard primaries exchanging the larger of their configured communication rates. Traffic follows the lowest weighted-cost route. Per-link traffic sums bytes per second over every traversed link, so a multi-hop flow contributes on each hop. Bandwidth enforcement checks the aggregate rate against each link capacity. The reported communication cost is traffic multiplied by the weighted route cost.

Search visits both shard choices and replica combinations. Results distinguish a proven infeasible search from a budget-exhausted search with `search_complete` and a `search_limit` diagnostic. The seed uses stable hashing and does not depend on process randomness.

Run checks with:

```sh
cargo test --manifest-path projects/model-shard-placement-planner/Cargo.toml --offline
cargo clippy --manifest-path projects/model-shard-placement-planner/Cargo.toml --all-targets --offline -- -D warnings
```
