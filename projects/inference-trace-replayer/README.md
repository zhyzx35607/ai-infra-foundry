# inference-trace-replayer

Deterministic offline replay of inference request traces for comparing serving capacity and batching assumptions.

Trace input is UTF-8 JSONL, one versioned request per line:

```json
{"schema_version":1,"id":"req-1","arrival_ms":0,"prompt_tokens":256,"output_tokens":64,"tenant":"team-a","slo_ms":500}
```

`id` must be unique and non-empty, token counts must be positive, and `arrival_ms` is a non-negative integer in milliseconds. `tenant` and `slo_ms` are optional. Input order does not affect replay: requests are ordered by arrival time and then ID.

Each configuration is a JSON object with positive `prefill_tokens_per_second` and `decode_tokens_per_second`, a nonzero `max_batch_size`, optional `batch_window_ms` (default 0), `default_slo_ms` (default 1000), and a positive `max_events` bound (default 10,000,000). Service time is rounded up to whole milliseconds. Each batch consumes summed prompt tokens in the prefill stage followed by summed output tokens in the decode stage on a single shared serving lane. A batch forms until it reaches its size limit or the window expires. This intentionally compact model exposes queueing and capacity effects; it does not model per-token interleaving or GPU-specific scheduling.

Run one or more configurations against the same trace:

```sh
cargo run --manifest-path projects/inference-trace-replayer/Cargo.toml -- trace.jsonl fast.json slow.json
```

The CLI emits a canonical compact JSON array, in configuration input order. Metrics use integer milliseconds and parts per million; percentiles use nearest-rank selection. Per-request latency decomposes into queue wait, batch formation, prefill, and decode time.
