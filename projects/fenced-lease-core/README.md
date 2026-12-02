# fenced-lease-core

A deterministic lease coordination model with monotonically increasing fencing generations. The virtual clock advances only when replay events specify a later `at` tick; leases expire at the exact `expires_at` boundary. Renewals retain their token, while acquisition after expiry or release creates a new generation.

`WriteGuard` models the storage-side fence: a token below the highest accepted token is rejected. A new higher token advances the fence. At the current token, retries are idempotent only when the same key and value were already accepted; a different key or value is a conflict. The guard is intentionally independent of the coordinator, representing a resource that persists its highest observed generation.

Replay is newline-delimited JSON. Events are `acquire`, `renew`, `release`, and `write`, each with an explicit `at` tick. Pauses are represented by gaps between ticks, and delayed writes by a later write event retaining an older token. For example:

```json
{"event":"acquire","at":0,"owner":"a","ttl":5}
{"event":"acquire","at":6,"owner":"b","ttl":5}
{"event":"write","at":7,"token":1,"key":"k","value":"late"}
```

Run `cargo run --quiet --manifest-path projects/fenced-lease-core/Cargo.toml --bin lease-replay -- projects/fenced-lease-core/fixtures/stale-owner.jsonl` for a human-readable transition and write report. `cargo test --manifest-path projects/fenced-lease-core/Cargo.toml` runs behavioral checks.
