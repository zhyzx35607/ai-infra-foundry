# Topology-Aware Weighted Rendezvous Placement

This standalone Go module implements deterministic weighted rendezvous placement for model shards and replicated service partitions. Stable preferred placement is exposed separately from the capacity-constrained batch planner, so a capacity decision cannot silently alter the underlying rendezvous ranking.

The ranking uses an exponential race. For each key and node, a domain-separated SHA-256 digest produces a uniform variate `u` in `(0, 1)`. The race time is `-ln(u) / weight`; nodes sort by ascending race time. This is equivalent to weighted rendezvous selection, and the exponential formulation makes weight proportional to selection probability. The implementation maps the digest's high 52 bits to a representable floating-point variate and breaks exact score ties by digest and node ID. Seed, key, and node ID are encoded with explicit domains and length prefixes.

The replica selector applies distinct-node and rack/zone constraints to the stable ranking and returns structured infeasibility details if the requested diversity cannot be satisfied. The batch planner enforces hard node capacities, tries ranked fallbacks, and reports keys that cannot be placed. Migration compares capacity-aware plans across membership snapshots and lists moved keys.

## CLI

`go run ./cmd/placement <command>` supports `place`, `rebalance`, `simulate`, and `verify`.

Node lists use semicolon-separated records in the form `id|weight|rack|zone|capacity`. Rack, zone, and capacity are optional; capacity defaults to the number of requested keys for capacity-aware commands. Keys are read one per line from `--key-file` or generated as `key-00000000`, etc. The `place` command defaults to stable preferred placement; pass `--capacity-aware` to invoke the batch planner.

Examples:

```sh
go run ./cmd/placement place --seed 7319 --nodes 'n1|2|r1|z1;n2|1|r2|z1' --count 20
go run ./cmd/placement rebalance --seed 7319 --old-nodes 'n1|1|r1|z1;n2|1|r2|z1' --new-nodes 'n1|1|r1|z1;n3|1|r3|z2' --count 100
go run ./cmd/placement simulate --seed 7319 --keys 100000 --nodes 32 --replicas 3
go run ./cmd/placement verify --seed 7319 --keys 100000 --nodes 32 --check-weighted-balance --check-topology --check-removal-stability
```

The reports include weighted load against each node's expected share, replica rack/zone diversity, moved-key counts, overflow, and capacity violations as appropriate. `verify` exits nonzero when a requested statistical, topology, or removal-stability check fails.

## Validation

```sh
go test ./...
go vet ./...
go run ./cmd/placement verify --seed 7319 --keys 100000 --nodes 32 --check-weighted-balance --check-topology --check-removal-stability
```
