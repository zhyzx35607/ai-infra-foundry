# Prompt Cache Workload Simulator

A deterministic, offline simulator for multi-tenant prompt-prefix caches. Cache identity is `(tenant, prefix)`, so identical prefix labels across tenants never share cached work. Capacity is measured in tokens and includes no hidden overhead. An entry larger than capacity is counted as an admission rejection.

## Trace format

JSONL requests use `tenant`, `prefix`, non-negative `arrival`, positive integer `tokens`, and optional non-negative integer `priority`. Arrivals must be nondecreasing. Blank lines are ignored; unknown or missing fields are rejected.

## Use

Run from this directory with Python 3.11+ (no runtime dependencies):

```sh
PYTHONPATH=src python -m prompt_cache_sim.cli generate /tmp/trace.jsonl --seed 7 --requests 1000
PYTHONPATH=src python -m prompt_cache_sim.cli sweep fixtures/repeated.jsonl --capacity 64
PYTHONPATH=src python -m prompt_cache_sim.cli simulate fixtures/repeated.jsonl --capacity 64 --policy ttl-eviction --ttl 3
```

`sweep` compares LRU with always admission, TTL admission, TTL-first eviction, and priority admission. TTL is measured from last hit when refreshing an existing entry; expiry happens before lookup when `expires_at <= arrival`. TTL eviction evicts the earliest expiry (then oldest insertion, then key); entries without expiry rank last. Output is compact, key-sorted JSON, with per-tenant hit rates, Jain fairness over tenant request hit rates, token reuse, saved prefill tokens, churn, occupancy, and estimated latency. Latency is a deterministic estimate (1 ms hit overhead plus 0.02 ms per uncached prompt token), not a serving-system measurement.

## Checks

```sh
PYTHONPATH=src python -m pytest
ruff check src tests
```
