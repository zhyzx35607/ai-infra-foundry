# Tenant Prefix Cache

A Rust cache kernel for reusable token-state blocks. The cache keeps tenant-scoped token paths in a radix trie, returns the deepest cached prefix, interns immutable state payloads by byte content within each tenant, and evicts entries under global and per-tenant token and payload limits.

## Run the workload

```sh
cargo run --manifest-path projects/tenant-prefix-cache/Cargo.toml -- \
  --operations 100000 --tenants 8 \
  --capacity-tokens 65536 --tenant-quota-tokens 8192 \
  --capacity-bytes 16777216 --tenant-quota-bytes 4194304
```

The deterministic workload includes repeated prompts and shorter prompts whose states are prefixes of longer requests. The output reports hit rate, mean and maximum reuse depth, resident tokens, shared and private payload bytes, eviction causes, and isolation probes. The isolation probes issue the same token sequence in multiple tenant namespaces and count a finding only if one tenant observes another tenant's cached result.

Run the concurrent lookup benchmark with `cargo bench --manifest-path projects/tenant-prefix-cache/Cargo.toml --bench workload`. It preloads separate tenant corpora, probes isolation across tenant namespaces, then runs four read-mostly worker threads against the cache and reports lookup throughput, reuse, memory, and eviction metrics.

## Verification

```sh
cargo test --manifest-path projects/tenant-prefix-cache/Cargo.toml --all-targets
cargo clippy --manifest-path projects/tenant-prefix-cache/Cargo.toml --all-targets -- -D warnings
```
