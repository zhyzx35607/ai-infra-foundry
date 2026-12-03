# GPU Tile Autotuner

A deterministic Rust library and JSON CLI that searches bounded M/N/K matrix-kernel tiles, warp counts, and pipeline stages. It complements launch-geometry planners by choosing tile-level configurations and ranking feasible choices with a resource-aware latency model.

## Run

```sh
cargo test --manifest-path projects/gpu-tile-autotuner/Cargo.toml --offline
cargo clippy --manifest-path projects/gpu-tile-autotuner/Cargo.toml --offline --all-targets -- -D warnings
cargo run --manifest-path projects/gpu-tile-autotuner/Cargo.toml --offline -- projects/gpu-tile-autotuner/fixtures/synthetic.json
```

The CLI reads one JSON input file or `-` for stdin and writes a pretty JSON report. Inputs are limited to 1 MiB. Each tile, warp, and stage axis accepts 1 to 64 positive values. `max_evaluations` limits the Cartesian search to at most 100,000 configurations, and `top_k` controls how many feasible configurations are returned.

## Input and report

The input has `workload`, `device`, and `search` objects. Workload dimensions use `m`, `n`, and `k`, with `element_bytes`, `flops_per_mac`, and `launch_overhead_us`. Device rates use GB/s and TFLOP/s. The device also describes per-block and per-SM shared memory, registers, threads, blocks, warp size, transaction size, and SM count. Older inputs may omit `shared_memory_bytes_per_sm`, `max_threads_per_block`, `max_registers_per_thread`, and `sm_count`. Those fields default to per-block shared memory multiplied by the block limit, 1024 threads, 255 registers, and one SM.

The report ranks feasible configurations by estimated latency and includes rejected configurations with resource metrics and rejection reasons. Search diagnostics distinguish evaluated, feasible, rejected, and omitted combinations, count pruning reasons, and report both evaluation-limit and `top_k` truncation.

The cost model accounts for A-tile reuse across N tiles, B-tile reuse across M tiles, output writes, transaction utilization on contiguous rows, padded matrix operations, estimated shared-memory and register use, resident blocks and occupancy, pipeline-stage memory overlap, and launch overhead. Register use, occupancy scaling, and pipeline benefits are estimates that omit compiler allocation granularity and cache effects.
