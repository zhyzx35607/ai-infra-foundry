# Deterministic DNS Cache Policy Engine

A standalone DNS response cache core with an injectable monotonic clock and a JSONL replay CLI. DNS names are ASCII labels canonicalized to lowercase without a final root dot; RR types and classes are canonicalized to uppercase. Invalid names, record tokens, empty positive answers, zero positive TTLs, unsupported negative RCODEs, and negative responses with a zero RFC 2308 lifetime are rejected during construction and JSON parsing.

Positive response TTLs are capped by `max_ttl`. Negative NXDOMAIN and NODATA (`NOERROR`) lifetimes are `min(SOA TTL, SOA.MINIMUM, max_negative_ttl)`. Entries expire at `now >= expires_at`. Since the clock uses unsigned 64-bit seconds, an insert is rejected if its expiration time cannot be represented. Expired entries are collected on clock advances, lookups, insertions, and occupancy reads, so they do not occupy capacity or count as evictions. Full caches admit the new response and evict the least-recently-used live entry; access sequence numbers provide stable LRU order even when several operations share one clock tick. Replacements refresh the value and lifetime without consuming another slot. Counters separately report hits, misses, expirations, admissions, replacements, rejections, and evictions.

Run the CLI with an input file or pipe JSONL on standard input:

```sh
cargo run --manifest-path projects/dns-cache-policy-engine/Cargo.toml -- \
  --input workload.jsonl --capacity 128 --max-ttl 86400 --max-negative-ttl 3600
cargo run --manifest-path projects/dns-cache-policy-engine/Cargo.toml -- --capacity 128 < workload.jsonl
```

Each non-empty line is one event. Time is simulated in seconds from zero and changes only through `advance` events:

```json
{"op":"advance","by":5}
{"op":"insert","key":{"name":"www.example.","rr_type":"A","class":"IN"},"value":{"kind":"positive","records":["192.0.2.10"],"ttl":60}}
{"op":"insert","key":{"name":"missing.example","rr_type":"AAAA","class":"IN"},"value":{"kind":"negative","rcode":"NXDOMAIN","soa_ttl":300,"soa_minimum":60}}
{"op":"lookup","key":{"name":"www.example","rr_type":"A","class":"IN"}}
```

The CLI emits a deterministic JSON report containing the final simulated time, live occupancy, per-outcome counters, and ordered results for lookup and insert events. `fixtures/replay-boundaries.jsonl` is an exact-boundary workload used by the behavioral tests.

Verify with:

```sh
cargo test --manifest-path projects/dns-cache-policy-engine/Cargo.toml
cargo clippy --manifest-path projects/dns-cache-policy-engine/Cargo.toml --all-targets -- -D warnings
```
