# MCP Session Gateway Core

This standalone Go module provides per-client session state, request correlation, upstream call cancellation, idle expiry, and bounded notification replay.

## Event delivery

Each session assigns increasing cursors to published events. `Publish` returns `ErrBackpressure` when the retained buffer is full. Clients release retained events with `Acknowledge(cursor)`. `Resume(cursor)` returns events after the cursor, the available cursor range, and `Gap=true` when acknowledged history is no longer retained. `WaitResume` waits for a later event or context cancellation. A gap requires the client to recover state through its application protocol.

## Requests

`Session.Call` assigns a unique request ID and forwards it with the session ID to the upstream. Caller cancellation and session removal cancel the upstream context. Retries are caller-controlled. The gateway does not promise exactly-once tool execution, since a disconnected caller may not know whether an upstream completed a request.

## Limits and verification

`Limits` controls the per-session event capacity, concurrent upstream calls, and idle timeout. The fixture runner accepts JSONL scenario documents and writes one deterministic JSON object per scenario:

```sh
go test -race ./...
go vet ./...
go run ./cmd/fixture-runner
```

Fixture operations include `publish`, `disconnect`, `reconnect`, `ack`, `resume`, and `call`. Upstream modes `failure` and `cancel` exercise error and cancellation paths.
