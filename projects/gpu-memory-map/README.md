# GPU Workload Memory Placement Analyzer

`gpu-memory-map` estimates live device-memory occupancy and plans reusable byte slots from versioned JSONL workloads. It runs without an accelerator.

Each input line is one object with `schema_version: 1`, a workload `id`, and `allocations`. Allocations have unique IDs, positive `size_bytes`, a half-open lifetime `[start, end)`, a power-of-two `alignment`, and a `pool`. Optional `non_aliasing` pairs prevent reuse even where lifetimes do not overlap. Optional `pool_capacities` allow placement-capacity diagnostics.

Run the analyzer with `cargo run --manifest-path projects/gpu-memory-map/Cargo.toml < projects/gpu-memory-map/fixtures/synthetic.jsonl`. Each JSONL output report declares `report_version: 1`, baseline peak live bytes, planned pool extents, estimated savings, per-pool peak occupancy and fragmentation, deterministic placement offsets, reuse explanations, and infeasibility diagnostics. Lifetimes ending at a timestep are released before allocations starting at that timestep.

`peak_by_pool` is a simultaneous live-byte peak. `fragmentation_by_pool` is planned address-space extent minus the live-byte peak, capturing alignment padding and unusable holes in the greedy placement. The placement heuristic visits allocations by pool, start time, descending size, then ID, and chooses the first compatible slot.
