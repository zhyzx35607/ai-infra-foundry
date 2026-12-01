# Distributed rate-limit semantics simulator

This module compares token-bucket and sliding-window admission across replicas. It processes requests in timestamp/input order, with reproducible generated arrivals from `seed`, explicit request placement, and JSONL fault intervals. Coordination modes are `local` (independent full policies), `periodic` (per-replica quota shares synchronized at `sync_interval`), and `centralized` (one shared policy). Faults carry delayed, reordered, or dropped synchronization updates and reports expose message and convergence counters.

Times use integer ticks; token refill rates are tokens per tick. Sliding-window membership expires at or before `at-window`. Each input line is one independent scenario, and each output line is a deterministic report with outcomes, admitted rate, burst overshoot against a single configured policy envelope, Jain fairness across client admission ratios, and synchronization measures.

```sh
go run ./cmd/limit-sim -input scenarios.jsonl
go test ./...
go vet ./...
```

Example:

```json
{"seed":42,"duration":100,"replicas":3,"clients":4,"policy":"token_bucket","coordination":"local","limit":5,"capacity":5,"rate":0,"arrivals":30}
```
