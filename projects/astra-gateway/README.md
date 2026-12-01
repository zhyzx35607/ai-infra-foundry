# Astra Gateway

A small async LLM proxy supporting OpenAI-compatible chat completions and responses endpoints, plus Anthropic Messages request/response shape translation.

## Run

Set `ASTRA_CONFIG` to JSON containing a `listen` address and an `upstreams` array. Each upstream has a `name`, `base_url`, optional `weight`, and optional `api_key`.

```sh
ASTRA_CONFIG='{"listen":"127.0.0.1:8080","upstreams":[{"name":"local","base_url":"http://127.0.0.1:9000","weight":1}]}' cargo run --manifest-path projects/astra-gateway/Cargo.toml
```

`ASTRA_UPSTREAMS` can provide just the upstream array when no full configuration is supplied. `ASTRA_LISTEN` overrides the listen address. Configuration also accepts `max_retries`, `cache_capacity`, `rate_per_second`, and `rate_burst`. `/health` returns a readiness document and `/metrics` exports Prometheus text metrics. Retries use exponential delay with jitter. Per-key token buckets, a bounded response cache, circuit suppression, and estimated token costs are maintained in process memory.
