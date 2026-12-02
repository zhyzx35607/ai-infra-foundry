# gRPC load shedder

This Go package classifies unary RPC arrivals by tenant, priority, estimated service cost, and deadline slack. It applies bounded per-tenant outstanding and queued limits, a bounded global queue, capacity tracking, configurable queue-pressure shedding, and deadline feasibility checks. Decision records contain request identifiers and scheduling metadata only. Request payloads are neither accepted nor retained.

Times and estimated costs share integer units, typically milliseconds. Lower slack than `MinSlack` is rejected. `PressureThreshold` is a fraction of the configured queue capacity. `Complete(now)` frees completed slots and dispatches queued requests by descending priority, then arrival and request ID.

Each JSONL trace line has `version: 1` and a nested `request` object with `id`, `tenant`, `method`, `arrival`, `deadline`, `estimated_cost`, and `priority` fields.

```sh
go test ./...
go vet ./...
go run ./cmd/grpc-load-shedder -trace ./traces/seeded.jsonl
```
