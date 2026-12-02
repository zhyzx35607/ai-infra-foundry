# LLM Prefix Cache Admission Planner

An offline simulator for tenant-isolated prompt-prefix cache admission. It consumes complete, bounded token sequences, so it can estimate policy outcomes without connecting to a model server.

## Workload format

The input JSONL contains one versioned workload record. Each request has a tenant namespace and an ordered list of token identities.

```json
{"version":1,"requests":[{"tenant":"team-a","tokens":["system","hello"]}]}
```

Exact identity preserves token strings. Case-insensitive identity lowercases them before prefix matching. Cached entries are namespaced by tenant.

## Commands

```text
llm-prefix-cache-planner generate SEED COUNT TENANTS sharing|no-sharing PREFIX_LEN OUTPUT.jsonl
llm-prefix-cache-planner simulate CONFIG.json WORKLOAD.jsonl exact|case-insensitive all|frequency|reuse-aware|recency OUTPUT.jsonl
```

Configuration is JSON with `budget` in bytes. `token_bytes` controls the estimated per-token cost, while `max_input_tokens` and `max_tenant_bytes` bound ingestion. The optional `length_weight` and `recency_weight` adjust the reuse-aware eviction score.

The simulator reports token hit rate, tokens admitted over the run, eviction count, final budget use, per-tenant metrics, and Jain fairness over tenant hit rates. Reports are JSONL, with one row per selected policy.
