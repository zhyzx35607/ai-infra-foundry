# Go Scheduler Trace Analyzer

Offline analyzer for normalized Go scheduler transitions. This version supports the documented **go-scheduler-trace JSONL v1** interchange format; it does not claim to decode Go's binary runtime trace. One header object must come first:

```json
{"format":"go-scheduler-trace","version":"1"}
```

Each following JSON object has `time_ns` (nonnegative monotonic nanoseconds), `goroutine` (positive ID), `type`, and optional `processor` (required and nonnegative for `run`). Events are `create`, `runnable`, `run`, `block`, `wake`, and `end`. `create` begins in runnable state; `run` moves runnable/wakeup to running; `block` moves running to blocked; `wake` moves blocked to wakeup; `end` closes any tracked state. Blank lines and lines beginning `#` are ignored. Malformed individual events produce diagnostics and are skipped. Unsupported or missing format headers and oversized lines fail ingestion.

The scanner caps a line at 1 MiB. Analysis sorts transitions by timestamp, goroutine ID, and type to make equal-time handling deterministic. Intervals are half-open `[start,end)`. A trace ending with an open state closes it at the final accepted event timestamp and marks it truncated. Runnable delay includes queued runnable time; wakeup delay counts time after a wake until execution; processor utilization is busy nanoseconds divided by the observed trace span. This normalized adapter can be fed by an offline converter for a particular Go runtime trace release.

Run:

```sh
go test ./...
go vet ./...
go run ./cmd/trace-analyzer -input fixtures/synthetic.jsonl
go run ./cmd/trace-analyzer -input fixtures/synthetic.jsonl -text -top 5
```
