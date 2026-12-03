# Kafka Partition Skew Planner

An offline CLI for comparing Kafka partition-count and key-assignment scenarios. It consumes one JSON scenario per stdin line and emits a deterministically ranked JSON array for each scenario. It never connects to a broker.

A scenario supplies `trace_file` or an embedded `trace` string containing JSONL records with `key` and positive integer `count` fields. It supplies `partition_counts`, optional `strategies` (`hash`, `greedy`), optional `sample_rate` in `(0,1]`, and either `topology_file` or embedded `topology` together with `current_partitions`. Trace and topology files use JSONL. Topology records contain a key and its current partition ID. Repeated trace keys are aggregated, while duplicate topology keys are rejected. File paths are resolved from the CLI process working directory.

`hash` uses Kafka's default Java Murmur2 key hash, masks the sign bit, and applies modulo the candidate partition count. `greedy` uses deterministic largest-processing-time-first assignment to the least-loaded partition. It is a balancing heuristic, not an optimality guarantee. Results rank by excess max-to-mean load ratio, then estimated movement fraction, partition count, and strategy.

The output includes projected partition loads, max/mean skew, p95 tail load relative to mean, Gini imbalance, hot-partition excess ratio, movement estimate, topology coverage, and uncertainty. Movement metrics are `null` without a current topology. When topology covers only some observed keys, `moved_events` counts known moved events and `movement_coverage` reports the event-frequency share with known current ownership. A supplied `sample_rate` is interpreted as the fraction of events observed. The planner reports the corresponding unobserved event fraction, while key frequencies and placement for unobserved events remain unknown. If sample completeness is omitted, the output says projections assume the supplied trace is complete.

Inputs and output are bounded. Scenario and JSONL record lines are limited to 1 MiB, trace input to 256 MiB, 1,000,000 rows and 250,000 unique keys, topology input to 16 MiB and 250,000 keys, keys to 4096 UTF-8 bytes, candidate partition counts to 100,000, plan combinations to 256, key assignments to 10,000,000, and total emitted projected partitions to 2,000,000. Unknown fields, malformed records, invalid counts, duplicate topology keys, invalid partition IDs, and oversized plans are rejected.

Run checks from the repository root:

```sh
cargo test --manifest-path projects/partition-skew-planner/Cargo.toml
cargo clippy --manifest-path projects/partition-skew-planner/Cargo.toml --all-targets -- -D warnings
```

Run the bundled uniform and Zipf-like scenarios from the project directory:

```sh
cd projects/partition-skew-planner
cargo run --quiet < fixtures/scenarios.jsonl
```
