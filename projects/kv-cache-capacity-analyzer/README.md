# KV-cache Capacity Analyzer

`kv-cache-capacity-analyzer` estimates decoder KV-cache demand from model geometry and a bounded request workload. It compares a contiguous allocation with a fixed-token-block allocator, including block tail waste, reusable shared prefixes, allocator reservations, admission capacity, and capacity shortfalls. All calculations use checked integer arithmetic and byte counts; this is cache capacity accounting, not a full device-memory estimate (weights, activations, runtime workspaces, and safety headroom must be accounted for separately).

Run against a JSON scenario file, or pass JSON on standard input:

```sh
cargo run --manifest-path projects/kv-cache-capacity-analyzer/Cargo.toml -- projects/kv-cache-capacity-analyzer/fixtures/seeded.json
```

The command emits a deterministic, versioned JSON report. Use `--summary` for a compact CLI view of peak reserved memory, maximum admissible concurrency, fragmentation, and any capacity shortfall for each allocator:

```sh
cargo run --manifest-path projects/kv-cache-capacity-analyzer/Cargo.toml -- --summary projects/kv-cache-capacity-analyzer/fixtures/seeded.json
```

An optional input path is accepted; without one, the command reads standard input. Malformed, unknown, or out-of-range fields are rejected.

## Scenario format

The top-level `schema_version` is currently `1`. `model` defines the decoder cache geometry: `layers`, `kv_heads`, `head_dim`, and `precision_bytes` (bytes per stored KV element). The per-token cache cost is:

```text
2 × layers × kv_heads × head_dim × precision_bytes
```

The factor of two accounts for keys and values. `workload.requests` contains each request's prompt length and generation budget; these are both reserved in the estimate. A request may specify `shared_prefix_id` and `shared_prefix_tokens`. Requests with the same prefix ID reuse the prefix storage once, rather than charging those prefix tokens for every request. The prefix length is part of each request's prompt length and must agree for all requests in the group.

`total_memory_bytes` is the memory budget available to the cache allocator. `reserved_bytes` and `reserved_percent_bps` (basis points, where 100 bps is 1%) reduce that budget before request admission. `policy.block_tokens` sets the fixed-block allocator's block size; contiguous allocation does not round requests to blocks. Both policies are evaluated against the same workload and effective budget.

For example, the included fixture uses a 32-layer model with 8 KV heads, 128-wide heads, and 2-byte elements, so each token consumes 131,072 bytes (128 KiB) across keys and values. Three requests share a 128-token prefix. The report makes the resulting prefix savings and fixed-block tail waste visible. Each policy result includes available bytes, peak reserved and payload bytes, fragmentation, admitted and rejected counts, maximum admissible concurrency, capacity shortfall, and per-request allocations.

## Development checks

```sh
cargo test --manifest-path projects/kv-cache-capacity-analyzer/Cargo.toml
cargo clippy --manifest-path projects/kv-cache-capacity-analyzer/Cargo.toml -- -D warnings
```
