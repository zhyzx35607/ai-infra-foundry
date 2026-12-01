# Prefill/decode simulator

Deterministic simulator for request-level prefill and autoregressive decode stages. Requests are JSONL objects with `id`, `arrival` (seconds), `prompt_tokens`, `output_tokens`, and optional absolute `deadline`.

```sh
cargo run --release -- generate --seed 42 --count 500 > workload.jsonl
cargo run --release -- run --input workload.jsonl --policy load-aware
cargo run --release -- sweep --input workload.jsonl
```

The sweep holds prefill worker count and service rate fixed while increasing decode workers. Metrics are emitted as JSON, one record per configuration. Queue capacity bounds admitted request count. `shared`, `separate`, and `load-aware` are accepted routing policy identifiers. Pool capacities and stage rates are configurable.
