# GPU Tile Autotuner

A deterministic, hardware-description-driven search library and JSON CLI for bounded GPU kernel tile spaces. It estimates shared-memory and register use, resident blocks and occupancy, arithmetic intensity, memory coalescing, and a roofline-style latency with launch overhead. Each rejected candidate carries its resource constraint reasons.

Input is a single JSON object containing `workload`, `device`, and `search` fields. Run with `cargo run --manifest-path projects/gpu-tile-autotuner/Cargo.toml --offline -- projects/gpu-tile-autotuner/fixtures/matmul.json`. Use `-` as the input path to read JSON from stdin. The search evaluates the Cartesian product in declared axis order and caps evaluation at 100,000 candidates.
