# Deterministic DNS Cache Policy Engine

A standalone, clock-injected DNS response cache and JSONL workload replay tool. Positive TTLs are capped by `max_ttl`; negative TTLs follow RFC 2308's `min(SOA TTL, SOA MINIMUM)` and are capped by `max_negative_ttl`. Entries expire at `now >= expires_at`. Full caches admit the new record and evict the least recently used entry (insertion time breaks ties).

Run `cargo run --manifest-path projects/dns-cache-policy-engine/Cargo.toml -- --capacity 128 < workload.jsonl`. Events are one JSON object per line: `{"op":"advance","by":5}`, `{"op":"insert","key":{"name":"www.example","rr_type":"A","class":"IN"},"value":{"kind":"positive","records":["192.0.2.1"],"ttl":60}}`, and `{"op":"lookup","key":{...}}`. Negative values use `{"kind":"negative","rcode":"NXDOMAIN","soa_ttl":300,"soa_minimum":60}`. The CLI emits one deterministic JSON report with ordered outcomes, counters, simulated time, and occupancy.
