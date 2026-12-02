# NUMA Affinity Planner

A deterministic CLI for proposing worker-to-CPU affinity from a declared machine topology. It never changes host affinity or requires privileges.

Topology input explicitly models sockets, NUMA nodes, physical cores, and sibling CPU IDs. Nodes may reserve core IDs; workers can specify positive scheduling weight, memory exposure, a preferred NUMA node, and an optional allowed CPU set. Invalid references and duplicate topology identifiers are rejected.

Strategies are `compact` (prefer already-loaded nodes), `spread` (prefer less-loaded nodes), and `locality_weighted` (minimize weighted remote memory exposure before contention). Every plan reports remote memory bytes and penalty, sibling contention, reserved-core violations, total cost, and unsatisfied constraints. Reserved cores remain eligible as a last resort and are reported when used. Oversubscription is explicit in the sibling contention score.

Run `cargo run --release -- [input.json]`; without a path, JSON is read from stdin. `fixture.json` demonstrates multi-socket locality and a reserved core.

Example topology fragment:

```json
{"sockets":[{"id":0,"nodes":[{"id":0,"reserved_cores":[3],"cores":[{"id":0,"threads":[0,8]},{"id":3,"threads":[3,11]}]}]}]}
```
