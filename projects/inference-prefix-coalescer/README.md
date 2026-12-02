# Inference Prefix Coalescer

This Rust project replays inference arrivals through a bounded token-prefix index and forms deadline-aware batches. A merge requires matching model version, adapter, and decoding parameters. Prefix reuse is computed from the common token prefix, so each replay reports the estimated input tokens that can reuse prefill. Compatibility rejections include a stable reason for each failed constraint.

The index has a configured capacity and deterministic replacement order. Batch formation observes request deadlines, maximum batch size, maximum coalescing wait, and the minimum shared-prefix reuse threshold. Requests whose deadline has passed when a batch would be dispatched are excluded.

## Run

```sh
cargo test --manifest-path projects/inference-prefix-coalescer/Cargo.toml
cargo clippy --manifest-path projects/inference-prefix-coalescer/Cargo.toml --all-targets -- -D warnings
cargo run --manifest-path projects/inference-prefix-coalescer/Cargo.toml -- --input projects/inference-prefix-coalescer/fixtures/workload.json
```

The replay output is intended to be machine-readable JSON and includes formed batches, per-request coalescing decisions, estimated prefill savings, and rejected compatibility reasons. Replaying the same fixture with the same options produces identical output.

`fixtures/workload.json` includes two requests with a shared three-token prefix, plus requests with a different model version and decoding temperature. It also includes an arrival after the common deadline, which must not join a batch dispatched at or after that deadline. The fixture supports reproducibility checks by running the replay twice and comparing the outputs byte-for-byte.
