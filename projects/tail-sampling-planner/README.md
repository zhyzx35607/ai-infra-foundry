# Deterministic tail-sampling core

This standalone Go package buffers compact span summaries under trace-count, per-trace span, byte, and residence-time limits. Final decisions apply error, latency, lexically ordered attribute, then seeded probability policies. Capacity pressure evicts the oldest trace with trace-ID tie-breaking.

Run `go test ./...` and `go vet ./...`. The replay CLI reads JSONL span objects with `trace_id`, `span_id`, RFC3339 `at`, `duration_ns`, `error`, optional string `attributes`, and optional `bytes`. With no input it runs a seeded synthetic workload. Pass `-seed` to control probabilistic decisions.
