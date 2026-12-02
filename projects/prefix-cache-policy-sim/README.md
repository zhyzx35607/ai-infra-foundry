# Prefix cache policy simulator

Deterministic trace-driven simulation of a multi-tenant token trie. Every request has a tenant and a sequence of token IDs. A request reuses the longest resident prefix, and saved prefill work is the number of matched tokens. Trie capacity is bounded by token-node count and a separate node limit. The root is excluded from token capacity and included in node capacity.

Policies include LRU admission/eviction, future-repeat frequency admission with LFU eviction, and quota-aware admission/eviction. Tenant quotas count the nodes owned by each tenant; an omitted quota is zero for quota-aware admission. Shared prefixes count against each owner's quota while consuming only one shared physical node. Evictions remove least-recent/frequency leaf nodes and preserve shared ancestors. Saved tokens are the matched prefix length multiplied by request `weight`; hit counts remain request-based.

Trace JSONL records use `{"version":1,"tenant":"tenant-0","prefix":[1,2,3],"arrival_ms":0,"weight":1}`. Arrival times must be nondecreasing and weight must be positive. Configure token/node capacities and per-tenant quotas in JSON such as `{"capacity_tokens":4096,"capacity_nodes":4097,"quotas":{"tenant-0":1024}}`.

`cargo run --offline -- generate 1000 trace.jsonl` creates a deterministic skewed workload with seed 1. `cargo run --offline -- simulate trace.jsonl 4096 config.json` prints one JSONL report for each policy. `cargo run --offline -- sweep trace.jsonl 1024,2048,4096 4097` compares capacities. Reports include per-tenant request/hit/saved-token/eviction/occupancy metrics, aggregate hit rate, Jain fairness over tenant hit rates, and peak memory use. To reproduce a comparison, run the same `generate` and `simulate` commands twice and compare their JSONL output byte-for-byte.

Run `cargo test --offline` and `cargo clippy --offline --all-targets -- -D warnings`.
