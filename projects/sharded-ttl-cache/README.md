# Sharded TTL Cache

A bounded generic Go cache with shard-local LRU eviction, lazy and explicit TTL cleanup, injectable clocks, atomic statistics, and per-key loader coalescing. Each shard receives a fixed share of the total capacity (remainder slots go to early shards); capacity cannot be borrowed between shards.

`GetOrLoad` uses the first caller's context for the loader. Other callers can cancel their own wait without affecting the leader or the other waiters. Failed loads are returned to all current waiters and are not cached.

Run `go test -race ./...` and `go test -bench=. -benchmem ./...` from this directory. Run `go run ./cmd/cachebench` for a same-key burst report; it prints hit, miss, expiry, eviction, load, coalescing, and loader-call counters.
