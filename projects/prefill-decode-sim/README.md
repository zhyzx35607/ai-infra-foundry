# Prefill/decode simulator

Deterministic simulator for request-level prefill and autoregressive decode stages. Requests are JSONL objects with `id`, `arrival` (seconds), `prompt_tokens`, `output_tokens`, and optional absolute `deadline`.

```sh
cargo run --release -- generate --seed 42 --count 500 > workload.jsonl
cargo run --release -- run --input workload.jsonl --policy load-aware
cargo run --release -- sweep --input workload.jsonl
```

The sweep holds prefill worker count and service rate fixed while increasing decode workers. Metrics are emitted as JSON, one record per configuration. Queue capacity bounds the total number of admitted requests in service or waiting for either stage, and admission reserves capacity for the full request before prefill begins. `separate` uses independent prefill and decode pools. `shared` routes through a combined pool whose workers can perform either stage sequentially. `load-aware` chooses per request between those pools using projected completion times. Pool capacities and stage rates are configurable.
