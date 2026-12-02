# Seeded distributed-system fault schedule generator

Generate a deterministic schedule from a JSON configuration. The seed selects the repeatable pseudo-random sequence, and duration is the schedule horizon in ticks. Events use half-open intervals and retain generation order for reproducible replay.

```sh
cargo run --manifest-path projects/fault-schedule-generator/Cargo.toml -- generate projects/fault-schedule-generator/fixture-config.json > /tmp/schedule.jsonl
cargo run --manifest-path projects/fault-schedule-generator/Cargo.toml -- validate /tmp/schedule.jsonl
cargo run --manifest-path projects/fault-schedule-generator/Cargo.toml -- summarize /tmp/schedule.jsonl
```

JSONL starts with `{"record":"schedule","seed":476,"duration":12}`. Each following row is an event record with `record: "event"` and a tagged target and fault. Keep the header when storing or replaying a schedule because it records the seed and full duration, including trailing ticks without events. `validate` checks bounds, unique order values, fault parameters, and contradictory overlapping loss events. `summarize` reports counts by fault kind.

Configuration requires `seed`, positive `duration`, probabilities in `[0,1]`, positive `max_burst` and `max_events`, a scope, and nonempty node names. `per_link` chooses a directed link between distinct listed nodes. Optional `link_probability` and `fault_weights` default to `0.5` and equal weights. `max_delay_millis` defaults to zero, which still permits one-millisecond delays.
