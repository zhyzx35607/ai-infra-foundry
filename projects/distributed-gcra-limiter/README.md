# Distributed GCRA limiter

This Rust crate provides a deterministic GCRA core, atomic hierarchical policy evaluation, and a multi-shard replay simulator. Every timestamp is signed integer Unix nanoseconds supplied by the caller; the core never reads a wall clock.

The configured rate is an integer number of requests per second from 1 through 1e9. The spacing interval is rounded up to a whole nanosecond, which is conservative when the rate does not divide one billion. A weighted request with cost `c` advances theoretical arrival time by `c * interval`; its admission threshold uses only the remaining burst (`burst - c`). A rejected request leaves state unchanged and reports the delay until that same cost can be admitted.

## Single-shard replay

Input is JSONL with version 1 records. Timestamps are integer nanoseconds and cost defaults to one. Without `limits`, the CLI policy applies independently to each key:

```json
{"version":1,"key":"client-a","timestamp_ns":0,"cost":2}
```

Run with `single RATE BURST`; the older `RATE BURST` form remains supported:

```sh
cargo run --manifest-path projects/distributed-gcra-limiter/Cargo.toml --bin gcra-replay -- single 10 3 < projects/distributed-gcra-limiter/fixtures/single-shard.jsonl
```

Each decision row reports the admission result, reason, limiting key when rejected, retry delay, and resulting TAT. A final `type=metrics` row summarizes the replay. A request can supply limits to evaluate applicable slash-separated ancestors atomically:

```json
{"version":1,"key":"org/team/user-7","timestamp_ns":0,"cost":1,"limits":[{"key":"org","rate_per_second":100,"burst":20},{"key":"org/team","rate_per_second":10,"burst":3}]}
```

The most-specific applicable limit is checked first. A rejection reports that key and commits no state changes; a successful request advances every applicable limit.

## Multi-shard simulation

The simulator supports stable by-key or round-robin routing, a replication delay in nanoseconds, and bounded signed clock offsets. Missing offsets are zero; provided offsets are clamped to the configured absolute skew. Requests must be ordered by timestamp. Replication becomes visible at its due timestamp and merges TAT monotonically so delayed snapshots cannot roll back newer state.

```sh
cargo run --manifest-path projects/distributed-gcra-limiter/Cargo.toml --bin gcra-replay -- simulate 1000000000 1 2 2 1 round-robin 9,-9 < projects/distributed-gcra-limiter/fixtures/skewed-multi-shard.jsonl
```

Simulation output is JSONL: one decision row per request followed by aggregate metrics. Each decision includes the selected shard, retry delay, number of shards that would admit, and whether shard decisions diverged. `shard_decision_disagreements` counts unordered shard pairs that disagreed across all requests.

## Verify

```sh
cargo test --manifest-path projects/distributed-gcra-limiter/Cargo.toml
cargo clippy --manifest-path projects/distributed-gcra-limiter/Cargo.toml --all-targets -- -D warnings
```
