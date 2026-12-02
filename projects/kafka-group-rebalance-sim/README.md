# Kafka Group Rebalance Simulator

A deterministic, broker-free simulator for consumer membership changes and partition assignment. Scenario input and report output use JSON Lines with format version `1`.

## Commands

```text
kafka-group-rebalance-sim generate SEED PARTITIONS MEMBERS CHANGES OUTPUT.jsonl
kafka-group-rebalance-sim compare SCENARIO.jsonl REPORT.jsonl
kafka-group-rebalance-sim simulate SCENARIO.jsonl STRATEGY REPORT.jsonl
```

`compare` emits one report per strategy in range, round-robin, sticky order. `simulate` accepts `range`, `round_robin`, or `sticky`. Generated scenarios use a fixed-seed xorshift generator. Output is stable for identical inputs and crate versions.

Each scenario line contains `version`, a `group` with `id`, `partitions` (`topic` and `partition`), and initial `members` (`id` and optional positive `capacity`), plus `strategy` and an `events` array. Events have their own `version`, nondecreasing virtual-time `at`, rebalance `duration`, and a tagged `kind` such as `{"type":"join","member":{"id":"worker-2","capacity":1}}` or `{"type":"leave","member_id":"worker-1"}`. Scenario ingestion is bounded to 8 MiB, 100,000 events, and 100,000 partitions.

Reports include assignment churn, unavailable and unassigned partition-ticks, member load skew, and a sorted final assignment list. Unavailability is modeled as every partition unavailable for the duration of each rebalance. Load assignment is partition-count based. Member `capacity` is validated and retained in the model for workload description.

Run tests and lint with:

```sh
cargo test --manifest-path projects/kafka-group-rebalance-sim/Cargo.toml
cargo clippy --manifest-path projects/kafka-group-rebalance-sim/Cargo.toml --all-targets -- -D warnings
```
