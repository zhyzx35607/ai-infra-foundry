# Kafka Partition Skew Planner

Offline CLI for estimating key-frequency skew under candidate Kafka partition counts and assignment strategies. It consumes JSONL scenarios from stdin and emits one deterministically ranked JSON array per scenario. It never connects to a broker.

Each input line is an object with `trace` (embedded JSONL records `{ "key": "...", "count": positive_integer }`), `partition_counts`, optional `strategies` (`hash`, `greedy`), optional `sample_rate` in `(0,1]`, and optional pair `topology` plus `current_partitions`. Topology is a JSON array of `{ "key": ..., "partition": ... }` records. Repeated trace keys are aggregated. The topology provides current key ownership so moved events can be estimated.

`hash` uses stable 64-bit FNV-1a modulo partition count. This is a transparent offline hash simulation, not Kafka's Java `murmur2` default; use it to compare relative scenarios consistently, not to predict exact broker assignments. `greedy` is a weighted least-loaded assignment heuristic and represents an idealized reassignment upper bound. Output includes per-partition loads, max/mean skew, p95 tail load relative to mean, Gini imbalance, hot-partition risk, moved event count and fraction, and a sampling uncertainty caveat. Sampled counts are not expanded to guessed total traffic, and unseen-key risk is explicit.

Input is bounded: scenario lines 1 MiB, embedded traces 64 MiB / 1,000,000 rows / 250,000 unique keys, topology 16 MiB / 250,000 keys, key length 4096 bytes, and partition count at most 100,000. Unknown JSON fields, malformed records, duplicate topology keys, invalid counts, and invalid partition references are rejected.

Run:

```sh
cargo test --manifest-path projects/partition-skew-planner/Cargo.toml
cargo clippy --manifest-path projects/partition-skew-planner/Cargo.toml --all-targets -- -D warnings
cargo run --quiet --manifest-path projects/partition-skew-planner/Cargo.toml < projects/partition-skew-planner/fixtures/scenarios.jsonl
```

The bundled uniform and Zipf-like traces are deliberately small reproducibility fixtures.
