# Stream Sketch Engine

A small Rust library and JSONL runner for HyperLogLog cardinality estimates and Count-Min frequency estimates. Sketches use fixed, configured memory, saturating frequency counters, and reject merges whose full configurations differ.

## Use

Run `cargo run --manifest-path projects/stream-sketch-engine/Cargo.toml -- generate [seed] [events] [cardinality] [partitions]` to replay a deterministic synthetic workload. For JSONL input, omit `generate` and pipe lines such as `{"op":"add","key":"sensor-1","count":2}` or `{"op":"distinct","key":"sensor-1"}` to the binary. Stdout contains a deterministic JSON report with exact and estimated distinct counts, absolute error, frequency estimates, and configured sketch memory. Stderr reports measured event throughput, which varies at runtime.

The library exposes serde-compatible configuration and sketch representations, validation, insertion/update, estimation, memory accounting, merge, and deterministic workload generation. HLL precision is supported from 4 through 18. Frequency width, depth, and counter limit must be positive.

## Verify

`cargo test --manifest-path projects/stream-sketch-engine/Cargo.toml`

`cargo clippy --manifest-path projects/stream-sketch-engine/Cargo.toml --all-targets -- -D warnings`
