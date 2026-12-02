# Prefix Cache Policy Simulator

A deterministic token-prefix cache simulator compares exact-prefix LRU, frequency-aware admission, and subtree-aware eviction at a fixed token capacity. Capacity is the sum of the lengths of resident model-scoped prefix keys, modeling reusable prefix material as token units rather than estimating trie-node overhead.

Each JSONL input line is a request in arrival order. `tokens` is its prefix key; `model` isolates cache identity; optional `prefill_cost_per_token` weights avoided prefill work.

```json
{"model":"model-a","tokens":[11,12,13],"prefill_cost_per_token":2.0}
{"model":"model-a","tokens":[11,12,99]}
```

Run a trace from stdin or generate a reproducible workload:

```sh
cargo run --offline --manifest-path projects/prefix-cache-policy-simulator/Cargo.toml -- --capacity 256 < trace.jsonl
cargo run --offline --manifest-path projects/prefix-cache-policy-simulator/Cargo.toml -- --generate --seed 42 --requests 1000 --capacity 512
```

The CLI emits one JSON result per policy in stable order. Metrics include full/partial hits, misses, avoided tokens and weighted prefill work, eviction events, entries evicted, token churn, and occupancy. Inputs are bounded to 100,000 requests, 16,384 tokens per key, and 128 bytes per model identity. Distinct model identities never share entries.
