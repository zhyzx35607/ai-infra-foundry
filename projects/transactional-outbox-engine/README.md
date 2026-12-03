# Transactional Outbox Delivery State Engine

A storage- and broker-agnostic Rust model for transactional outbox delivery. `Engine::apply` validates each transition, while `Engine::recover` rebuilds state by replaying a JSONL event log. Applications can persist enqueue events atomically with their business transaction and append delivery events as work proceeds.

An enqueued record becomes available at `created_at`. Each claim increments its attempt count and receives a globally monotonic fencing generation assigned by replay order. An expired lease can be reclaimed with a new token, fencing off the previous worker. Renew, retry, dead-letter, and acknowledgement require the active unexpired token. Repeating an acknowledgement is idempotent only with the token that completed delivery. Attempts are bounded by each record's `max_attempts`. A retry at the limit or reclaim of an expired final attempt dead-letters the record.

The `outbox-sim` CLI reads one serialized event per line from stdin and prints deterministic counts for pending (including actively leased), delivered, retried, and dead-lettered events. The `retried` count reports events whose attempt count exceeds one. Invalid JSON or transition sequences exit nonzero.

```jsonl
{"kind":"enqueue","record":{"id":"evt-1","payload":{"order":42},"created_at":10,"max_attempts":3}}
{"kind":"claim","id":"evt-1","owner":"worker-a","now":10,"lease_until":20}
{"kind":"acknowledge","id":"evt-1","token":{"generation":1,"owner":"worker-a"},"now":11}
```

After a crash, replaying the log leaves the event leased until its expiry. A later claim event reclaims it and deterministically assigns the next generation. Persist the claim event before handing its token to a worker so recovery reconstructs the same fence.

```sh
cargo test --manifest-path projects/transactional-outbox-engine/Cargo.toml
cargo clippy --manifest-path projects/transactional-outbox-engine/Cargo.toml --all-targets -- -D warnings
cargo run --quiet --manifest-path projects/transactional-outbox-engine/Cargo.toml --bin outbox-sim < trace.jsonl
```
