# SWIM membership core

This Go module provides a transport-independent membership state machine and a deterministic in-memory cluster simulator. The core handles incarnation-based alive, suspect, and dead records, suspicion expiry, deterministic probe selection, indirect helper selection, and bounded retransmitted gossip.

Run the test suite from this directory:

```sh
go test ./...
```

Run the requested 25-node scenario:

```sh
go run ./cmd/swim-sim --nodes 25 --fail-node 7 --seed 73
```

The CLI writes JSON metrics including failure detection latency, false suspicions, convergence, transition trace, and transport-message count. Node identifiers are `node-0` through `node-N`; the failure flag accepts either the numeric suffix or full identifier.
