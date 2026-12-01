# HTTP Trace Replayer

A bounded Go engine for replaying development-service HTTP traces and comparing responses. It supports deterministic virtual-time dispatch, recorded-offset dispatch, concurrency and request-rate limits, cancellation, request budgets, redacted headers, and JSON reports.

## Trace format (version 1)

Each JSONL row represents a request. `offset_ns` is a non-negative nanosecond offset from replay start; rows must be ordered by offset. Bodies are optional base64-encoded bytes, capped by default at 1 MiB. Known secret-bearing headers (`Authorization`, cookies, proxy authorization, and `X-Api-Key`) are replaced with `[REDACTED]` when produced with `WriteTrace`; a trace supplied directly to the CLI is never rewritten. Optional expected responses can be recorded using an event row with `request` and `expected` members.

```json
{"version":1,"id":"r1","offset_ns":0,"method":"GET","path":"/health","headers":{}}
```

## Run

```sh
go run ./cmd/http-replay -trace fixtures/seeded.jsonl -target http://127.0.0.1:8080 -virtual-time -concurrency 4 -rate 20 -max-requests 100 -report report.json
```

Virtual time removes recorded delays while retaining row-order dispatch. The worker limit caps in-flight requests; `-rate` optionally limits dispatch to a maximum number per second. Ctrl-C cancels outstanding requests. Reports preserve trace order, include per-request status, latency, response bytes and errors, and contain status/body/header comparison details when expected responses are supplied. Latency is inherently measured and varies between runs.
