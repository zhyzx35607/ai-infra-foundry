# Transactional Outbox Delivery State Engine

A storage and broker agnostic Rust model for transactional outbox delivery. `Engine::apply` serializes validated events into deterministic transitions; applications can persist the event log alongside their database transaction and recover by replaying JSONL.

Each claim increments the monotonic attempt count and receives a fencing generation. Expired leases may be reclaimed, while renew, retry, dead-letter, and acknowledgement require the current unexpired token. Acknowledgement of an already delivered event is idempotent. Attempts are bounded by each record's `max_attempts`.

The `outbox-sim` CLI reads one serialized event per line from stdin and prints deterministic counts for pending (including actively leased), delivered, retried, and dead-lettered events. Invalid JSON or transition sequences exit nonzero.

```sh
cargo test --manifest-path projects/transactional-outbox-engine/Cargo.toml
cargo clippy --manifest-path projects/transactional-outbox-engine/Cargo.toml --all-targets -- -D warnings
```
