# OCI Layer Cache Planner

Replay an ordered sequence of image builds against bounded per-worker layer
caches. Layer digests identify reusable content, while worker-local caches
account for hits, misses, fetched bytes, and rebuild work. The planner accepts
compact JSON scenarios and compares deterministic eviction policies.

Each scenario has workers with a byte capacity and `lru` or `fifo` eviction
policy, followed by builds in replay order. A build names its worker and lists
ordered layers with `digest` and `size_bytes`. Digests use `sha256:` followed
by 64 hexadecimal characters. See [fixtures/shared-eviction.json](fixtures/shared-eviction.json)
for a shared-layer, eviction, and worker-reassignment example.

```sh
cargo run --offline -- --input fixtures/shared-eviction.json
cargo run --offline -- --input fixtures/shared-eviction.json --compare
cargo test --offline
cargo clippy --offline -- -D warnings
```

The parser enforces input-size and manifest-layer limits. Replay is deterministic
for a given scenario and cache policy.
