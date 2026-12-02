# DNS cache simulator

Deterministic discrete-event DNS cache model for positive records and negative answers. TTLs are measured in integer time units. Queries at an entry's exact expiration timestamp miss. Concurrent queries for a name while its upstream response is pending are coalesced. Lookup latency units are 1 for a cache hit, 2 for a coalesced query, and 10 for an upstream lookup.

## Trace format

Provide a JSON trace on stdin or with `--input FILE`:

```json
{"queries":[{"at":0,"name":"api.example"}],"responses":[{"at":1,"name":"api.example","answer":{"kind":"positive","value":"192.0.2.1"},"ttl":30}]}
```

Negative answer example: `{"kind":"negative","rcode":"NXDOMAIN"}`. Run `cargo run -- --policy both --capacity 128` to emit one versioned JSONL result for each eviction policy. Use `--policy lru` or `--policy fifo` for one policy. Repeat `--sweep-capacity N` and `--sweep-policy lru|fifo|both` to sweep dimensions; the CLI runs the Cartesian product in capacity order, then policy order, and emits one stable schema-versioned JSONL row per combination. For example, `cargo run -- --sweep-capacity 32 --sweep-capacity 128 --sweep-policy lru --sweep-policy fifo` emits four rows.
