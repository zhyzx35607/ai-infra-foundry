# Retry Budget

A deterministic discrete-event simulator for deadline-propagating retries and hedged attempts. Every attempt consumes one request-budget unit and one global-budget unit when launched. Retry attempts wait for the prior attempt and deterministic full-jitter backoff. Hedges launch concurrently up to the configured in-flight limit and cancel remaining active work when a successful attempt finishes. Every scheduled attempt is bounded by the request's absolute deadline.

## Compare a seeded scenario

```sh
cargo run --manifest-path projects/retry-budget/Cargo.toml --locked -- scenario --seed 42 --requests 1000
```

The CSV report includes success rate, p50/p95/p99 completion latency, attempt count and amplification, deadline exhaustion, budget denial, and cancelled hedge counts.

## Run custom traces

Use `run --policy policy.json --input traces.jsonl`. Each nonempty JSONL row is a `RequestTrace` containing `arrival_seconds` and a `trace` with parallel `latencies_seconds` and `failures` arrays. Missing latency entries mean no further attempt can be scheduled. Missing failure entries count as failures. The policy file uses the `Policy` fields serialized in snake case.
