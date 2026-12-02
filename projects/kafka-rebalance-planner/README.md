# Kafka Consumer-Group Rebalance Planner

An offline deterministic planner for Kafka topic partitions and consumer groups. The JSON-lines CLI reads one scenario per line and outputs comparison plans for `range`, `round_robin`, and `sticky` strategies. It never connects to Kafka.

Each scenario has `consumers` with `id`, positive integer `capacity`, and `available` (defaults to false), `partitions` with `topic` and `partition`, optional `previous` ownership records, optional `joins`, `leaves`, `unavailable` consumer IDs, and optional `strategies`. If strategies are omitted, all three are evaluated. Consumer IDs and partitions are sorted for deterministic tie-breaking. Capacity determines proportional target ownership. Joins are added before leaves are applied, and unavailable members receive no assignments.

Each plan includes current assignments, per-consumer counts and target counts, moved partition count and rate, assignment gaps, count imbalance, and disruption (movement plus gaps). Movement counts current partitions whose owner changes. Missing previous ownership does not count as movement.

Example:

```json
{"consumers":[{"id":"a","capacity":1,"available":true},{"id":"b","capacity":1,"available":true}],"partitions":[{"topic":"orders","partition":0},{"topic":"orders","partition":1}],"previous":[],"strategies":["range","round_robin","sticky"]}
```

Run `cargo test --manifest-path projects/kafka-rebalance-planner/Cargo.toml` and `cargo run --quiet --manifest-path projects/kafka-rebalance-planner/Cargo.toml < projects/kafka-rebalance-planner/fixtures/rebalance.jsonl` from the repository root.
