# Cache Eviction Workload Simulator

A deterministic, standard-library Python simulator for comparing cache eviction policies under changing object sizes, expirations, and access patterns. It reports request and byte hit rates alongside capacity use and eviction churn so policy tradeoffs are visible across workload phases.

## Trace format

Traces are bounded JSON arrays of requests. Each request has an increasing `request_id`, non-decreasing integer `timestamp`, non-empty `key`, positive integer `size_bytes`, optional absolute integer `expires_at`, `tenant`, and `phase`. Tenant and phase default to `default`. Requests are processed in input order. Expired entries are removed before a request is looked up, and an entry whose expiration is at or before the request timestamp is expired. Trace validation rejects malformed records and traces above the configured event bound.

Example:

```json
[
  {"request_id": 0, "timestamp": 1, "key": "catalog/a", "size_bytes": 4, "expires_at": 20, "tenant": "web", "phase": "warmup"},
  {"request_id": 1, "timestamp": 2, "key": "catalog/b", "size_bytes": 2, "tenant": "web", "phase": "warmup"},
  {"request_id": 2, "timestamp": 3, "key": "catalog/a", "size_bytes": 4, "tenant": "web", "phase": "steady"}
]
```

## Policies and measurement

The reference policies are LRU, LFU, and segmented LRU (SLRU). Each run uses an explicit byte capacity and admission rule. The default admission behavior admits an object that fits after evicting as needed; objects larger than the full capacity are bypassed. The simulator tracks request hits, bytes served from cache, current and peak byte occupancy, evicted bytes and objects, and per-phase results. Expiration removals are counted separately from capacity evictions.

The seeded generator produces reproducible traces with configurable length, key-space and size bounds, locality/frequency skew, scan traffic, expiration, tenants, and phases. A policy sweep replays the same trace for each policy and emits JSON, including the seed and configuration used to construct generated workloads.

## Run

From this directory, use the Python module entry point:

```sh
python3 -m cache_sim generate --seed 7 --requests 10000 --output trace.json
python3 -m cache_sim sweep --trace trace.json --capacity 4096 --policies lru,lfu,slru --output results.json
```

Use `python3 -m cache_sim --help` and the subcommand help for the complete option list. Output is deterministic for identical input, options, and seed.

Run the offline test and lint checks with:

```sh
python3 -m unittest discover -s tests -v
python3 -m ruff check .
```
