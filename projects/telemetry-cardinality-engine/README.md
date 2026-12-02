# Telemetry Cardinality Engine

A streaming exact-series cardinality tracker with a hard active-series bound, inactivity retention, deterministic metric/dimension growth attribution, and explicit overflow decisions.

The CLI accepts JSON Lines. Configure at the start of a stream, send samples, then request a report:

```json
{"type":"configure","max_series":100,"retention":60,"overflow":{"policy":"aggregate"}}
{"type":"sample","metric":"http_requests","labels":{"service":"api","pod":"p1"},"timestamp":1}
{"type":"report"}
```

Overflow policies are `{"policy":"reject"}`, `{"policy":"aggregate"}`, and `{"policy":"top_k","k":20}`. Aggregate and reject decisions do not add distinct series; aggregate is reported as an intentional coalescing decision for downstream handling. The top-k policy reserves no more than `k` active series per metric and rejects new identities when the global budget is full. Decisions contain a stable reason string, active count, and eviction count. Timestamps are unsigned monotonic event-time seconds; a series expires when its last observation is older than `now - retention`.

Run `cargo test --manifest-path projects/telemetry-cardinality-engine/Cargo.toml` or pipe JSONL to `cargo run --manifest-path projects/telemetry-cardinality-engine/Cargo.toml --bin cardinality-replay`.
