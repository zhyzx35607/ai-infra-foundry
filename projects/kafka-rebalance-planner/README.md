# Kafka Rebalance Planner

Deterministic offline planning for Kafka topic partitions. It does not connect to or mutate a Kafka cluster. Input and output use one JSON object per line; empty input lines are ignored.

```json
{"topics":{"orders":4},"partition_locality":{"orders":{"0":"east","1":"west"}},"consumers":[{"id":"consumer-a","capacity":2,"locality":"east"},{"id":"consumer-b","capacity":1,"locality":"west"}],"strategy":"incremental","previous":[]}
```

`topics` maps each topic to its partition count. `partition_locality` is optional. `previous` is an array of `{ "partition": {"topic": "orders", "partition": 0}, "consumer": "consumer-a" }` entries. Strategies are `range`, `round_robin`, and `incremental` (default). The incremental planner retains valid previous owners while staying within weighted capacity targets, then places remaining partitions by normalized load, locality, and consumer ID. It emits assignments and diagnostics for movement, load skew, unassigned partitions, and overload.

Run `cargo run --manifest-path projects/kafka-rebalance-planner/Cargo.toml -- --strategy incremental --max-partitions 100000 --max-consumers 10000 < input.jsonl`. Limits are configurable with the two flags and cannot exceed the crate's hard bounds.
