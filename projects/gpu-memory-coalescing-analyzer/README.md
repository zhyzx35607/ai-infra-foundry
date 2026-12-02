# GPU Global-Memory Access Coalescing Analyzer

This offline Rust CLI maps active lane byte ranges to fixed-size memory sectors. Each unique sector touched by an instruction is counted once as a transaction. The model is intentionally explicit and does not model caches, replay, write combining, or architecture-specific behavior.

## Trace format

Version 1 JSON contains at most 100,000 instructions. Each instruction has `operation` (`read` or `write`) and up to the configured warp width of lane records. A lane has an unsigned byte `address`, positive byte `width`, and optional boolean `active` defaulting to true. Lane list positions identify lane numbers. Inactive lanes are ignored, including their widths and addresses.

```json
{"version":1,"instructions":[{"operation":"read","lanes":[{"address":0,"width":4},{"address":4,"width":4,"active":true}]}]}
```

## Run

```sh
cargo run --manifest-path projects/gpu-memory-coalescing-analyzer/Cargo.toml -- synthetic contiguous --warp-width 32 --sector-size 32 --width 4
cargo run --manifest-path projects/gpu-memory-coalescing-analyzer/Cargo.toml -- synthetic strided
cargo run --manifest-path projects/gpu-memory-coalescing-analyzer/Cargo.toml -- analyze trace.json --warp-width 32 --sector-size 32
```

The synthetic command provides `contiguous`, `strided`, `misaligned`, and deterministic `gather` patterns. JSON output includes per-instruction sectors, useful and transferred bytes, transactions, utilization, and aggregate metrics.

Running the binary without a subcommand preserves the earlier tensor-layout JSON-lines interface. Its types remain available through the `legacy` module.
