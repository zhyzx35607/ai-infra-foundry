# RPC Retry Analyzer

`rpc-retry-analyzer` evaluates retry policies locally. It makes no network calls and does not use telemetry.

## Model v1

Input is one JSON object per line. All durations are integer nanoseconds. `retry_budget` counts retries after the initial attempt. Exponential backoff for retry `n` is `min(initial_ns * multiplier^(n-1), max_ns)`. `jitter_fraction` adds a bounded positive jitter, so the worst-case delay is the capped backoff multiplied by `1 + jitter_fraction`. A value of zero disables jitter.

```json
{"version":"v1","name":"example","deadline_ns":1000000000,"attempt_timeout_ns":200000000,"retry_budget":2,"backoff":{"initial_ns":50000000,"multiplier":2,"max_ns":250000000,"jitter_fraction":0.2}}
```

The simulator assumes every attempt consumes its full timeout and every retry uses maximum jitter. It emits each attempt's start and end offsets, whether its full timeout fits, the maximum attempt amplification, and diagnostics. Attempt windows are clipped at the deadline. A retry whose backoff reaches the deadline is not started. Diagnostic codes are `RETRY_AMPLIFICATION`, `IMPOSSIBLE_RETRY_BUDGET`, and `DEADLINE_EXHAUSTION`.

## Run

```sh
go test ./...
go vet ./...
go run ./cmd/analyzer < fixtures/zero-budget.json
```

The command reads JSONL from stdin and writes one deterministic JSON result per input line. Invalid records produce a JSON object with an `error` field and processing continues.
