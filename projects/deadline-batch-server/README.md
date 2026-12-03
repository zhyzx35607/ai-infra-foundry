# Deadline-aware inference batching server

This Go module provides a bounded HTTP admission queue, tenant-aware batch scheduler, and deterministic dense linear CPU backend. It uses only the Go standard library.

## Build and run

```sh
go test -race ./...
go vet ./...
go build ./cmd/batchserver
go run ./cmd/batchserver verify --seed 49 --requests 5000 --tenants 4
```

Start a local server and run a load generator in another terminal:

```sh
go run ./cmd/batchserver serve --listen 127.0.0.1:8080 --queue-limit 1024 --batch-size 16 --max-wait 5ms
go run ./cmd/batchserver load --addr http://127.0.0.1:8080 --requests 1000 --tenants 4
```

The load report includes queue delay, deadline misses, average batch fill, rejected requests, and per-tenant service shares. `GET /stats` exposes the scheduler counters as JSON.

## Inference API

`POST /v1/infer` accepts one JSON request. `deadline` is an absolute RFC3339 timestamp.

```json
{
  "id": "request-1",
  "tenant": "tenant-a",
  "compatibility_key": "dense-f64-v1",
  "deadline": "2030-01-01T00:00:00Z",
  "input": [0.25, -0.5]
}
```

Requests sharing a compatibility key may be put in one batch. Requests with invalid metadata or JSON receive HTTP 400, full queues receive HTTP 429, expired deadlines receive HTTP 408, and successful results include the original request ID and its output vector.

## Scheduling and execution policy

`MaxQueue` bounds waiting requests. The currently executing batch is separate from this queue. `MaxBatchSize` caps a homogeneous batch, and `MaxWait` controls how long the scheduler waits for compatible work before dispatching a partial batch. Per-tenant deficit round robin allocates request service turns. Within each tenant's compatible queue, the earliest deadline is selected first, with FIFO ordering for equal or absent deadlines.

Backend execution is single-worker and non-preemptive. Once a batch enters `Backend.Infer`, cancellation or deadline expiry stops that caller's wait but does not interrupt the batch or affect other batch members. Cancellation while queued removes the request, so it cannot be executed. Shutdown stops admission and drains queued work before returning.

The backend interface accepts a context and homogeneous request slice and returns results keyed by request ID. The scheduler validates the result set and demultiplexes outputs by ID, so backend result ordering cannot transfer one request's output to another caller. `backend.NewDenseLinear` constructs the deterministic row-major affine CPU backend.
