# LLM Routing Calibrator

This provider-independent replay engine compares ordered model-routing policies against bounded request metadata and recorded outcomes. It only reads fixture data and never calls a provider. Each request is replayed in input order: the first successful outcome that satisfies the request's capabilities, cost and latency ceilings, and remaining policy budget is selected.

## Commands

Generate synthetic fixtures and compare three example policies with a seed and optional request count (default `100`, maximum `500000`). The same seed and count produce byte-identical JSON output.

```sh
cargo run --manifest-path projects/llm-routing-calibrator/Cargo.toml --offline -- sweep 42 100
```

Replay newline-delimited request and outcome events with a JSON policy.

```sh
cargo run --manifest-path projects/llm-routing-calibrator/Cargo.toml --offline -- replay projects/llm-routing-calibrator/fixtures/policy.json projects/llm-routing-calibrator/fixtures/requests.jsonl projects/llm-routing-calibrator/fixtures/outcomes.jsonl
```

## Data and metrics

Schema version `1` requires explicit event versions, token counts, capability sets, outcome success state, and route identities. Requests may set per-request cost and latency ceilings; policies may set an aggregate cost ceiling and an ordered fallback list. Unknown JSON fields are rejected. Event IDs, provider/model names, and policy names are limited to 128 UTF-8 bytes; each token count is limited to 1,000,000; each input stream is limited to one million events; and policies may contain at most 1,024 routes. Costs are integer micro-units and latencies are integer milliseconds.

Output reports assignments, estimated spend, routed and unrouteable counts, integer mean latency, and p50/p95/p99 latency. Percentiles use the nearest-rank convention. `policy_violations` counts fallback candidate attempts rejected because selecting them would exceed the cumulative policy budget; an over-budget candidate can be skipped in favor of a later fallback. Assignments identify the selected provider and model as separate JSON fields, so route names containing `/` remain unambiguous. BTree-based collections and stable request/policy order keep JSON output deterministic.
