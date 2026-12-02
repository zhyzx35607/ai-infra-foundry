# Partition Rebalance Simulator

This Rust library and CLI simulate deterministic Kafka-style partition assignments with range, round-robin, and sticky strategies. Consumers with no subscriptions or a `"*"` subscription can consume every partition. Other subscription values match partition IDs. Partitions without an eligible consumer are reported as gaps.

## JSON input

```json
{
  "partitions": ["orders-0", "orders-1", "payments-0"],
  "consumers": [
    {"id": "consumer-a", "subscriptions": ["orders-0", "orders-1"]},
    {"id": "consumer-b", "subscriptions": ["*"]}
  ],
  "prior_ownership": {"orders-0": "consumer-a"},
  "events": [
    {"action": "join", "consumer": {"id": "consumer-c", "subscriptions": []}},
    {"action": "leave", "consumer": {"id": "consumer-a"}}
  ]
}
```

`prior_ownership` and `events` are optional. Event actions are `join` and `leave`. A leave event uses the consumer ID and does not require subscriptions. Inputs are validated for unique non-empty partition and consumer IDs, valid ownership references, legal membership transitions, subscription values, and supported workload limits.

The initial assignment and each membership event produce a snapshot. `moved` counts partitions whose owner changed from the preceding snapshot. `total_movement` sums movement over all snapshots. `convergence_steps` is the number of produced snapshots. Sticky assignment keeps each still-eligible prior owner, then assigns remaining partitions to the least-loaded eligible consumer with consumer ID as a deterministic tie-breaker.

## Run

Run a seeded generated workload and compare all strategies:

```sh
cargo run --offline --manifest-path projects/partition-rebalance-simulator/Cargo.toml -- \
  --seed 42 --partitions 12 --consumers 3 --strategy all
```

Use `--strategy range`, `--strategy round_robin`, or `--strategy sticky` to emit one report. For JSON input, use `--input workload.json` or pipe the JSON on standard input. Output is a JSON array of reports.

Run the tests with:

```sh
cargo test --offline --manifest-path projects/partition-rebalance-simulator/Cargo.toml
```
