# Quantized Kernel Dispatch Planner

This hardware-independent Rust crate selects among declared quantized matrix kernels. It rejects unsupported format, accumulation, dimension-multiple, alignment-arithmetic, and workspace combinations before execution. Accepted candidates use a deterministic estimated-cost function and lexical kernel-name tie-break. No device code is compiled or invoked.

`cargo run --manifest-path projects/quantized-kernel-dispatch/Cargo.toml -- plan projects/quantized-kernel-dispatch/tests/fixtures/cases.json` is not a valid plan input because the fixture groups workloads. Use an input with `schema_version`, `workload`, `candidates`, and `policy`. `compare` accepts the shape-bucket benchmark schema in `benches/shape-buckets.json`.

Kernel declarations include quantization formats, required m/n/k multiples, byte alignment constraints, accumulation types, required and maximum workspace, and a relative latency factor. Workloads state dimensions, operand formats, accumulation, and optional workspace budget. The benchmark report compares policies with frequency-weighted estimated cost over explicitly named shape buckets.

Run `cargo test --manifest-path projects/quantized-kernel-dispatch/Cargo.toml` and `cargo clippy --manifest-path projects/quantized-kernel-dispatch/Cargo.toml --all-targets -- -D warnings`.
