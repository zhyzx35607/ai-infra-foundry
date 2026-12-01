# Deterministic Test Shard Planner

A standalone Rust planner for parallel test suites. It resolves historical durations with a configurable fallback, groups tests with the same affinity into indivisible scheduling units, then places longest units first on the least-loaded shard. A bounded move pass reduces makespan while preserving affinity groups. Setup cost is charged once per setup key on each shard that uses it.

Each input line is a version 1 JSON object with `inventory.tests`, `history.durations_ms`, and `config.shard_count`, `config.fallback_duration_ms`, plus optional `config.improvement_passes`.

```sh
cargo run --manifest-path projects/test-shard-planner/Cargo.toml -- plan < projects/test-shard-planner/fixtures/example.jsonl
cargo run --manifest-path projects/test-shard-planner/Cargo.toml -- generate --seed 219 --count 100 --shards 8
cargo run --manifest-path projects/test-shard-planner/Cargo.toml -- compare --seed 219 --count 100 --shards 8
```

`plan` consumes versioned JSONL requests and emits one versioned JSONL report per request. Reports include assignments with explanations, per-shard test and setup costs, predicted duration, makespan, imbalance, and diagnostics for fallback timings, skew, empty inventories, and idle shards. Duplicate IDs, unknown timing IDs, invalid affinity/setup values, and conflicting setup costs are rejected with line-numbered errors.

The comparison command creates a seeded skewed workload, reports its planned and round-robin makespans, and fails if the planner loses to the baseline. Durations and setup costs are integer milliseconds. Assignments and ties are stable for identical input.
