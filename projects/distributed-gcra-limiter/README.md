# Deterministic GCRA limiter

This Go module provides a timestamp-driven Generic Cell Rate Algorithm core, a bounded per-key state store, and a JSONL replay command. It has no runtime dependencies.

## Replay input

Each input line is a version 1 request. Timestamps use RFC 3339 with optional nanosecond precision. `cost` defaults to one.

```json
{"version":1,"key":"client-a","timestamp":"2026-01-01T00:00:00Z","cost":1}
```

Run one or more policies against the same input stream. Each policy has an independent state store.

```sh
go run ./cmd/gcra-replay --policy standard:20:5 < fixtures/traffic-v1.jsonl
go run ./cmd/gcra-replay --policy strict:10:2 --policy relaxed:20:5 < fixtures/traffic-v1.jsonl
```

Policy syntax is `NAME:RATE_PER_SECOND:BURST`. `--capacity` limits retained keys per policy and `--ttl` controls idle-state expiration. The output is JSONL version 1, one row per input request and policy. It includes the decision, retry duration in nanoseconds, and bounded-store pressure counters.

GCRA time is stored as Unix nanoseconds. The interval is rounded up to whole nanoseconds, and rates above one billion events per second are rejected. Arithmetic overflow is reported as an invalid policy transition.

## Verify

```sh
go test -race ./...
go vet ./...
```
