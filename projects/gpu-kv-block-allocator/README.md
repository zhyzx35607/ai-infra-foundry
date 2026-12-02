# GPU KV-cache block allocator

Deterministic simulator for fixed-size KV-cache block allocation. Workloads are JSON with a seed, block size, capacity, and sequence arrivals. Sequences specify prompt and growth token counts, duration, and an optional prefix key. Sequences with a live matching prefix share its blocks by reference.

Run `cargo run --manifest-path projects/gpu-kv-block-allocator/Cargo.toml -- --workload workload.json`. The CLI compares first-fit and best-fit by default. Add `--policy first-fit` or `--policy best-fit` for one policy, and `--admission preempt` to evict oldest active sequences under pressure.

```json
{"seed":17,"block_bytes":16,"blocks":64,"sequences":[{"id":"request-1","arrival":0,"prompt_tokens":32,"growth_tokens":8,"duration":10,"prefix":"system-prompt"}]}
```

Event ordering is deterministic by time, with completions before arrivals and arrivals ordered by ID. Reports include block peaks, internal waste, failures, preemptions, and final free/reserved counts.
