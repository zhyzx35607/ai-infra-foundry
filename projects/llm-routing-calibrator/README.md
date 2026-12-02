# LLM Routing Calibrator

A provider-independent offline replay engine for comparing model-routing policies against bounded request metadata and recorded provider outcomes. Replay never calls provider APIs. A route is eligible when its successful recorded outcome satisfies request capabilities and per-request ceilings. The simulator tries eligible routes in policy fallback order and respects the aggregate policy budget in request input order.

## Commands

Generate deterministic synthetic fixtures and compare three example policies with a seed and optional request count.

```sh
cargo run --manifest-path projects/llm-routing-calibrator/Cargo.toml --offline -- sweep 42 100
```

Replay newline-delimited request and outcome events using a JSON policy.

```sh
cargo run --manifest-path projects/llm-routing-calibrator/Cargo.toml --offline -- replay fixtures/policy.json fixtures/requests.jsonl fixtures/outcomes.jsonl
```

The event schema is versioned at `1`. Requests include token counts, required capabilities, and optional cost and latency ceilings. Outcomes include provider/model identity, observed tokens, latency, cost, supported capabilities, and success status. A policy lists ordered fallback routes and an optional aggregate cost ceiling. JSON output uses stable field ordering and deterministic assignments.

`policy_violations` counts fallback route attempts rejected by the aggregate policy budget. Requests are replayed in input order because budget consumption is cumulative.
