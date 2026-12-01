# gRPC admission controller core

A standalone Go package for deterministic RPC admission and overload control. `Request` carries method class, arrival and deadline timestamps, estimated service cost, priority, and tenant key. The core starts work when service capacity is free, otherwise applies deadline feasibility and bounded queue checks. Queued requests are dispatched by priority and weighted virtual service, with stable arrival/ID tie breaking.

Times and costs use the same integer unit, typically milliseconds. `Complete(now)` signals that the active service slot became free and starts at most one queued request. Stats report accepted, queued, rejected, rejection reasons, and queue high-water mark.

Run `go test ./...` and `go vet ./...` from this directory. The seeded comparison CLI emits JSON:

```sh
go run ./cmd/sim -seed 211 -requests 500
```
