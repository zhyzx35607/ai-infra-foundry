# HTTP Load Replay

A bounded Go HTTP trace replayer for repeatable service comparisons. Trace records are newline-delimited JSON and use absolute `at_ms` offsets or incremental `after_ms` delays. Each record preserves its ID in the `X-Replay-ID` header.

```json
{"id":"req-1","at_ms":0,"method":"GET","path":"/health","timeout_ms":500}
{"id":"req-2","after_ms":25,"method":"POST","path":"/echo","headers":{"Content-Type":"application/json"},"body":"{}","timeout":"1s"}
```

Run the local fixture server with `go run ./cmd/http-replay -fixture` and replay a trace with `go run ./cmd/http-replay -trace trace.jsonl -url http://127.0.0.1:8088 -speed 1 -concurrency 8 -format json`. Supported output formats are JSON, text, and CSV. Replay cancellation stops new arrivals and waits for in-flight requests to settle. JSON reports nanosecond latency summaries, histogram buckets, classifications, throughput, and peak concurrency.

`ReadTrace` defaults to a 16 MiB trace, 100,000 requests, and 1 MiB per body. Callers can override all three bounds.
