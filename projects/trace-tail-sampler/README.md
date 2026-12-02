# trace-tail-sampler

A bounded stateful tail sampler that holds spans until a trace ends, expires, or is evicted. Policies are deterministic: error status, duration threshold, attribute equality, seeded probabilistic fallback, and nested `any`/`all` composition. `sampled_end: true` marks a complete trace. Expiry and capacity eviction follow the configured `incomplete` behavior and produce explicit decision records.

Each input JSONL span has `schema_version: 1`, `trace_id`, `span_id`, and `timestamp_ms`; `duration_ms`, `status` (`unset`, `ok`, or `error`), `attributes`, and `sampled_end` are optional. Configuration is a JSON object with policy, positive `max_traces` and `max_bytes`, `ttl_ms`, and `incomplete` (`sample` or `drop`, default `sample`). Replay emits versioned decision JSONL to stdout and a final versioned statistics record to stderr.

```sh
cargo test --manifest-path projects/trace-tail-sampler/Cargo.toml
cargo run --quiet --manifest-path projects/trace-tail-sampler/Cargo.toml -- \
  projects/trace-tail-sampler/fixtures/spans.jsonl \
  projects/trace-tail-sampler/fixtures/policy.json
cargo fmt --manifest-path projects/trace-tail-sampler/Cargo.toml -- --check
cargo clippy --manifest-path projects/trace-tail-sampler/Cargo.toml --all-targets -- -D warnings
```
