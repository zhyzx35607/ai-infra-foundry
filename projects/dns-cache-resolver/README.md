# DNS cache resolver core

This standalone Go module provides canonical DNS query identity, a bounded concurrent LRU cache, RFC 2308 negative TTL calculation, in-flight coalescing, and bounded round-robin upstream retries.

Run verification from this directory with `go test -race ./...` and `go vet ./...`.

Run the deterministic local workload with `go run ./cmd/dns-harness`. Its single output line reports cache hits, misses, expiry, eviction, coalescing, upstream call counts, and cumulative upstream latency.

`Query` currently supports conventional ASCII DNS labels, with case-insensitive names and an optional trailing root dot. Upstream implementations can translate the typed query and response structs to their wire format.
