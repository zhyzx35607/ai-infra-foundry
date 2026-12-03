# Durable Work Queue

This Go module provides a single-node, append-only work queue with durable
enqueue, leased delivery, acknowledgement, and delayed retry. Each state
transition is written as a checksummed journal record and synced before the
HTTP operation reports success. Startup replays complete records, truncates an
incomplete final record, and fails closed on a complete record with invalid
framing or checksum.

Delivery is at least once. A worker can receive the same item again when its
visibility lease expires before acknowledgement, so workers should make their
effects idempotent. Each lease increments a durable generation. An
acknowledgement succeeds only for the current worker and generation while that
lease is unexpired. Expired leases use exponential retry delay starting at 100
milliseconds and capped at 30 seconds. Enqueue deduplication keys are retained
for the lifetime of the journal.

Run the service with `go run ./cmd/workqueue -data queue.journal -listen
127.0.0.1:8080`. The listener accepts literal loopback IP addresses only.

## HTTP API

- `GET /healthz` returns `{"status":"ok"}`.
- `POST /v1/enqueue` accepts `{"key":"unique-request-key","payload":{...}}`.
  A new enqueue returns 201 and a duplicate key returns the original item with
  200. Request bodies are limited to 1 MiB.
- `POST /v1/lease` accepts `{"worker":"worker-1","visibility_ms":30000}`.
  It returns a leased item, or 204 when no item is available.
- `POST /v1/ack` accepts `{"id":"job-...","worker":"worker-1","generation":1}`.
  It returns 204 for the current lease and 409 for a stale lease.

The service bounds active HTTP requests and drains handlers before syncing and
closing the journal during graceful shutdown. Durability depends on the local
filesystem honoring file sync operations. The journal is not replicated across
hosts.

## Verification

From this directory, run `go vet ./... && go test -race ./... && go build
./cmd/workqueue`, followed by `go run ./cmd/queuecheck --seed 731 --operations
2000 --crashes 20`.
