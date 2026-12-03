# TLS Session Resumption Workload and Cost Analyzer

This offline Rust tool replays sanitized connection events through a bounded LRU session cache. It compares configured capacity and expiry policies, estimates the full/resumed handshake mix, and estimates setup cost from the workload's observed latency means. Optional latency overrides let a team use its own full and resumed setup-cost model. No network access is used.

## Input schema

The JSON document has `schema_version: 1` and a non-empty `events` array. Every event has exactly these fields:

| Field | Meaning and bounds |
| --- | --- |
| `timestamp_ms` | Nonnegative integer; events must be ordered by this value. |
| `protocol` | `tls_1_2` or `tls_1_3`. |
| `resumption_outcome` | Recorded historical outcome: `full` or `resumed`. It calibrates observed rates and latency means; it does not force simulated outcomes. |
| `setup_latency_ms` | Recorded connection setup latency from 0 through 120,000 ms. |
| `cache_key` | `key_` plus 32 lowercase hexadecimal characters. This must be a stable pseudonym generated upstream, preferably with a keyed HMAC; the tool cannot establish that an input token is non-sensitive. |

Unknown fields are rejected, which prevents tickets, secrets, certificates, and arbitrary connection payloads from being accepted in the event schema. The parser accepts at most 128 MiB and one million events; a sweep is limited to 10,000 capacity/TTL combinations. Timestamps and event ordering are preserved exactly.

## Simulation semantics and metrics

Each event represents a connection attempt. A cache hit is a predicted resumed handshake; a miss is a predicted full handshake. Every attempt, including a miss, stores a new resumable session for its key. A hit refreshes the session's expiry and its LRU position. Expiry occurs when `expires_at_ms <= timestamp_ms`; expiry is checked before lookup. At capacity, insertion evicts the least recently used session. Misses are split into cold, expiry, and eviction misses; capacity and TTL are positive and bounded.

The report includes the recorded observed handshake counts and setup-latency distributions (nearest-rank p50/p95), simulated counts and hit ratio, cache peak occupancy and miss causes, plus estimated setup cost and savings against an all-full-handshake baseline. Cost estimation multiplies simulated counts by the observed mean setup latency for each recorded outcome. If a required outcome class has no latency samples, supply the corresponding `--full-setup-ms` or `--resumed-setup-ms` override.

## Run

```sh
cargo run --offline --manifest-path projects/tls-resumption-analyzer/Cargo.toml -- \
  projects/tls-resumption-analyzer/workloads/synthetic.json \
  --capacities 1,2,3 --ttls-ms 5
```

The report is deterministic JSON. The first capacity/TTL pair is the comparison baseline; deltas are reported against that pair. Capacity values are swept in the supplied order, with TTL values nested inside each capacity. To apply an external cost model, add `--full-setup-ms N --resumed-setup-ms N` (each argument is optional).

## Verify

```sh
cargo test --offline --manifest-path projects/tls-resumption-analyzer/Cargo.toml
cargo fmt --manifest-path projects/tls-resumption-analyzer/Cargo.toml -- --check
cargo clippy --offline --manifest-path projects/tls-resumption-analyzer/Cargo.toml --all-targets -- -D warnings
```
