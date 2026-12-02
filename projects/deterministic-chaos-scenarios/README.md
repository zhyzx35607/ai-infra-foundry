# Deterministic Chaos Scenarios

A framework-independent simulator for reproducible workflow faults. The JSONL format starts with a versioned scenario header containing a seed, operation list, and event bound. Each following line is a fault rule with a target selector (`*` matches every target) and a probability in millionths.

```sh
cargo run --manifest-path projects/deterministic-chaos-scenarios/Cargo.toml -- generate 284 20 1000 > scenario.jsonl
cargo run --manifest-path projects/deterministic-chaos-scenarios/Cargo.toml -- replay scenario.jsonl > trace.jsonl
```

Replay emits one JSON object per operation event in deterministic sequence order. Metrics are written to stderr. Delay advances a saturating virtual clock; drop and timeout produce failed outcomes; restart records failure and recovery events. The event limit is enforced before each trace record is appended.
