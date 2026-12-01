# GPU kernel resource auditor

A static, offline analyzer for version 1 JSON kernel declarations. It checks launch block and grid dimensions, checked block/grid products, total shared memory, and declared register use against the supplied device profile. It does not compile kernels or query hardware. Device profiles are explicit inputs, so results are only as accurate as those declared limits.

Each input line is one object with exactly these fields:

- `schema_version` is `1`.
- `kernel` has `name`, `registers_per_thread`, `static_shared_bytes`, and `dynamic_shared_bytes`.
- `launch` has three-element positive integer arrays `block` and `grid`.
- `device` has `architecture`, `max_threads_per_block`, three-element `max_block_dimensions` and `max_grid_dimensions`, `shared_memory_per_block`, `registers_per_multiprocessor`, `max_threads_per_multiprocessor`, `max_blocks_per_multiprocessor`, and `multiprocessor_count`.

The analyzer rejects unknown fields and malformed types. `architecture` labels the supplied profile and does not imply a built-in vendor table. Every limit, arithmetic, and schema rejection is an exact check against the input. Occupancy is an estimate based on declared registers and shared memory, capped by device thread and block limits. It omits register/shared allocation granularity, compiler allocation, spills, warp scheduling, and runtime effects. The reported min/max are equal for this capacity model, and should be read as a resource-capacity estimate rather than a performance prediction.

```sh
cargo test --manifest-path projects/gpu-kernel-resource-auditor/Cargo.toml
cargo clippy --manifest-path projects/gpu-kernel-resource-auditor/Cargo.toml --all-targets -- -D warnings
cargo run --quiet --manifest-path projects/gpu-kernel-resource-auditor/Cargo.toml < projects/gpu-kernel-resource-auditor/examples/synthetic.jsonl
```

Output is one deterministic JSON object per input line. `classification` is `accepted` or `rejected`; diagnostics include the schema field path, stable code, and whether the check is exact or estimated.
