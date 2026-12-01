# SSE Multiplexer

Dependency-free Go primitives for parsing and encoding incremental Server-Sent Events, tagging fan-in events by upstream source, and replaying a bounded event history. Each consumer has a byte-bounded queue. `Block` applies backpressure, `DropNewest` discards incoming events while incrementing `dropped_total`, and `CancelSlowClient` drops and closes a consumer whose queue cannot accept the next event.

`Multiplexer.Resume` accepts a decimal output ID and returns retained events after that ID. If retention removed the requested continuation, `Replay.Gap` is set. The HTTP handler reports this as an `event: replay-gap` frame, then continues from the oldest retained event. Output IDs increase monotonically across all publishers.

Run checks from this directory with `go test -race ./...` and `go vet ./...`. `go run ./cmd/load -consumer-delay=100ms` runs a deliberately slow HTTP consumer, publishes synthetic upstream events, and exposes queue/drop/replay/latency counters at `/metrics`.
