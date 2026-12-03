# Paged KV-cache allocator

A CPU-only model of transformer KV-cache memory for scheduler and memory-pressure simulations. It allocates fixed-size, aligned token blocks, tracks sequence page tables, shares immutable prefixes across forks, and copies a shared partial page before appending. Capacity pressure uses a deterministic second-chance clock to evict whole unpinned sequences. Per-tenant quotas constrain physical resident blocks.

## Run

```sh
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
cargo run --bin paged-kv-cache-sim
```

The simulator emits one JSON object with its workload metrics and invariant checks. Cache byte sizes use checked arithmetic. A configured capacity can leave a tail smaller than one aligned block; that tail is reported as fragmentation and is not allocatable.
