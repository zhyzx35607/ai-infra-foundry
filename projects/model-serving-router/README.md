# Model Serving Router

A small deterministic inference endpoint selector. It applies bounded schema validation, model and capability constraints, health and capacity eligibility, a latency budget, and EWMA latency estimates. Telemetry older than `stale_after_ms` is excluded by default; when stale telemetry is permitted its estimate is conservatively clamped to the maximum of the last sample and EWMA, with all inputs bounded to one hour.

Run with a JSON scenario file or pipe JSON on stdin:

```sh
cargo run --manifest-path projects/model-serving-router/Cargo.toml -- projects/model-serving-router/fixtures/seeded-scenario.json
```

The output is one JSON decision with the selected endpoint and a sorted explanation for every candidate. Candidate score is latency-weighted, then cost-weighted, with a degraded-health penalty; endpoint name breaks ties deterministically. Costs are integer micro-cost units per 1,000 tokens.

```sh
cargo test --manifest-path projects/model-serving-router/Cargo.toml
cargo clippy --manifest-path projects/model-serving-router/Cargo.toml -- -D warnings
```
