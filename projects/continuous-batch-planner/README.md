# Continuous Batch Planner

A deterministic Go simulator for continuous inference batching. It models prompt and estimated decode tokens, sequence limits, queueing, deadlines, and bounded batch formation windows.

## Workload format

JSONL begins with one header and follows with one request per line. Version 1 uses integer milliseconds and token counts.

```json
{"version":1}
{"id":"request-1","arrival_ms":0,"prompt_tokens":128,"decode_tokens_estimate":32,"deadline_ms":250}
```

Ingestion rejects unsupported versions, invalid or duplicate IDs, malformed events, oversized lines, and event counts above the caller's configured maximum. The CLI sets limits of 1 MiB per line and one million events.

## Run

```sh
go test ./...
go vet ./...
go run ./cmd/batchplan -seed 7 -requests 100 -policy both
go run ./cmd/batchplan -input fixtures/small.jsonl -policy both
```

The CLI emits one JSON summary per selected policy. FIFO orders by arrival time and then ID. Deadline-aware orders by deadline, arrival time, then ID. Both policies use the same token and sequence admission limits. Oversized requests are rejected, capacity-constrained requests are recorded in `deferrals`, and each request receives exactly one terminal decision. The simulator processes batches serially, with batch service duration estimated by the largest decode estimate in each batch.

Metrics include useful-token throughput, queue delay, request latency percentiles, token-budget utilization, estimated decode padding waste, and admitted requests whose estimated completion exceeds their deadline.
