# Distributed GCRA limiter

A deterministic Rust implementation of GCRA using explicit signed Unix nanoseconds. The library supports weighted costs, burst tolerance, retry timing, atomic hierarchical policies, and a multi-shard simulator with bounded clock skew and delayed state replication. The existing Go module remains available as a separate replay implementation.

## Replay

Input is JSONL with version 1 records. Timestamps are integer nanoseconds, and cost defaults to one.

```json
{"version":1,"key":"client-a","timestamp_ns":0,"cost":2}
```

Run the CLI with `RATE_PER_SECOND BURST` followed by JSONL on stdin.

```sh
cargo run --manifest-path Cargo.toml --bin gcra-replay -- 10 3 < fixtures/single-shard.jsonl
```

Each output row reports the decision, retry delay in nanoseconds, and resulting theoretical arrival time. The library simulator reports per-request shard decision divergence and aggregate disagreement metrics.

## Verify

```sh
cargo test --manifest-path Cargo.toml
cargo clippy --manifest-path Cargo.toml --all-targets -- -D warnings
```
