# dns-cache-core

A resolver-independent, bounded DNS response cache with deterministic time injection. Callers supply monotonic elapsed `Duration` values to insertion and lookup operations.

Run `cargo test`, `cargo fmt --check`, and `cargo clippy --all-targets -- -D warnings` from this directory. Run the fake-clock fixture with `cargo run`.

Names are validated and canonicalized to lowercase absolute DNS names. Positive entries use the minimum record TTL, capped by `max_ttl`. Negative responses use `negative_ttl`. Capacity eviction is deterministic oldest-insertion-first, with insertion sequence breaking ties. Stale responses are surfaced with explicit freshness metadata and caller-selected resolver-error mode.
