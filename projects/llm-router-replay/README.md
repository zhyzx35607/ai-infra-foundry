# LLM Router Replay

An offline, deterministic evaluator for versioned endpoint-routing policies. Request fixtures are JSON Lines (one typed request per nonempty line); policies are JSON documents. All score inputs use integers to avoid floating point and make replay output byte-stable.

```sh
cargo run --manifest-path projects/llm-router-replay/Cargo.toml -- replay --policy projects/llm-router-replay/fixtures/policy-v1.json --requests projects/llm-router-replay/fixtures/requests.jsonl
cargo run --manifest-path projects/llm-router-replay/Cargo.toml -- compare --before projects/llm-router-replay/fixtures/policy-v1.json --policy projects/llm-router-replay/fixtures/policy-v2.json --requests projects/llm-router-replay/fixtures/requests.jsonl
```

`replay` emits one deterministic JSON object containing per-request decisions, score breakdowns, rejection reasons, and endpoint counts. `compare` emits only requests where a selected endpoint, eligible constraints, scores, or tie-break policy differ. The aggregate endpoint drift rate is measured in parts per million. Candidate scores use weighted normalized cost, latency, and health penalty; ties resolve by endpoint name ascending. Cost budget is expressed in integer micro-cost units, with endpoint per-token rates in the same unit.

Input is bounded to 64 MiB per source and one million requests. Request and policy schemas both require `schema_version: 1`; duplicate request IDs and endpoint names, invalid token budgets, invalid health values, arithmetic overflow, and empty policies are rejected.

```sh
cargo test --manifest-path projects/llm-router-replay/Cargo.toml
cargo clippy --manifest-path projects/llm-router-replay/Cargo.toml --all-targets -- -D warnings
```
