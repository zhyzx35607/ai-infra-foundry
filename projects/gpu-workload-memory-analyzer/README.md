# GPU Workload Memory Analyzer

A deterministic staged-workload analyzer. It rounds backing allocations up to the configured allocator alignment, treats aliases as views that share the backing charge, and reports per-stage live allocations, peak stage(s), feasibility, and signed capacity headroom. Lifetimes include both endpoint stages.

`overlap` is either `sequential` (all active allocation intervals count together) or `concurrent`. In concurrent mode, allocations on different streams overlap even when their intervals name different stages; allocations on the same stream follow their inclusive stage interval. This conservative model attributes memory to named stages without pretending that stage order establishes cross-stream synchronization.

```sh
cargo run --offline --manifest-path projects/gpu-workload-memory-analyzer/Cargo.toml -- projects/gpu-workload-memory-analyzer/fixtures/alias-alignment.json
cargo run --offline --manifest-path projects/gpu-workload-memory-analyzer/Cargo.toml < workload.json
```

A feasible report exits 0, a valid over-capacity report exits 2, and malformed input exits 1. Output is deterministic JSON. Run checks with `cargo test --manifest-path projects/gpu-workload-memory-analyzer/Cargo.toml --offline` and `cargo clippy --manifest-path projects/gpu-workload-memory-analyzer/Cargo.toml --offline --all-targets -- -D warnings`.

Manifest fields: `device_capacity_bytes`, `allocator_alignment_bytes`, optional `overlap`, ordered `stages` (`id`, optional `stream`), and `allocations` (`id`, `size_bytes`, inclusive `start_stage`/`end_stage`, optional `alias_of`). Alias references must point directly to a non-alias backing allocation and must use the same lifetime; a view cannot exceed backing size.
