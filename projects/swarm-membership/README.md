# SWIM membership

A standalone Go SWIM-style membership library and UDP daemon. Each process has a monotonically increasing incarnation, tracks `alive`, `suspect`, `dead`, and `left` states, probes randomized peers, asks helpers for indirect checks after a missed direct probe, and disseminates bounded/coalesced membership updates. Equal-incarnation updates cannot clear suspicion; the suspected member refutes it by increasing its own incarnation.

## Run a local cluster

Build or run the daemon once per member, choosing a distinct UDP and HTTP port for each process:

```sh
go run ./cmd/swim node -id node-a -listen 127.0.0.1:7946 -http-listen 127.0.0.1:7947
go run ./cmd/swim node -id node-b -listen 127.0.0.1:7956 -http-listen 127.0.0.1:7957 -peer node-a=127.0.0.1:7946
```

The daemon prints JSON snapshots and counters periodically. `GET /state` and `GET /stats` expose those views; inspect a live node with:

```sh
go run ./cmd/swim inspect -url http://127.0.0.1:7947
```

Ctrl-C sends a final `left` update before shutdown.

## Deterministic simulation

```sh
go run ./cmd/swim simulate -nodes 8 -seed 314 -loss 0.08 -delay 0.10 -reorder 0.05 -rounds 100
```

The event-driven harness uses the seed to make fault injection and protocol choices repeatable. Crash rounds are available through the library's `SimulationConfig.CrashAt` map (`node-N` to round); results report convergence time, false suspicions, message counts, drops, delays, and crash detections.

## Verification

```sh
go test -race ./...
go vet ./...
```
