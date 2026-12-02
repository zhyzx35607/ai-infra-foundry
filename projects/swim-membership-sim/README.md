# Deterministic SWIM membership simulator

This standalone Go module runs a seeded, discrete-event simulation of direct probes, helper probes, suspicion timers, incarnation refutation, packet loss, bounded delay, failures, and time-bounded network partitions. Each observer maintains its own membership view. Results include an ordered per-observer transition trace, traffic/drop totals, failure detection latency, false positives, and final convergence.

```sh
go run ./cmd/swim-sim -nodes 7 -seed 42 -loss .08 -max-delay 150ms -duration 45s
go run ./cmd/swim-sim -nodes 7 -seed 42 -fail node-6@8s -duration 45s
```

Partitions can be configured through the Go API using `Config.Partitions`, with node ID groups and start/end virtual times. Failure time is configured through `Config.Failures`.

```sh
go test ./...
go vet ./...
```
