# Kafka Rebalance Planner

An offline, deterministic Kafka replica placement planner. It accepts one JSON request per line and emits one plan per line. It never connects to a Kafka cluster.

```json
{"brokers":[{"id":"broker-a","rack":"rack-1","capacity":4},{"id":"broker-b","rack":"rack-2","capacity":4}],"partitions":[{"topic":"orders","partition":0,"replicas":2}],"previous":[],"objective":"minimize_movement","require_rack_diversity":true}
```

The planner validates bounded inputs, unique broker and partition identities, positive capacity, known prior replicas, and rack labels. Objectives are `minimize_movement`, `balanced`, and `rack_diversity`. Capacity overloads, insufficient distinct brokers, and rack sharing are reported as violations. The result includes assigned replicas, the number of changed placements, and projected broker loads.

Run with `cargo run --offline --manifest-path projects/kafka-rebalance-planner/Cargo.toml < projects/kafka-rebalance-planner/fixtures/rebalance.jsonl`.
