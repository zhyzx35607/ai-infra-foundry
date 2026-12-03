# Triton Kernel Trace Analyzer

A bounded, GPU-free estimator for launch geometry and global-memory access
patterns described by a versioned JSON manifest. The analyzer models each
active lane's byte address, groups addresses into fixed-size memory sectors,
and reports sector count and useful-byte efficiency for each access.

## Manifest

The manifest uses `version: 1` and contains `transaction_bytes`, `kernel`, and
`accesses`. A kernel provides `name`, `warps`, `threads_per_warp`, three
`block_dims` and `grid_dims` values, `launches`, and `flops_per_program`. Every access provides
`name`, `kind` (`read` or `write`), `element_bytes`, `base_offset_bytes`, a
rank-matched `shape`, and a `strides` array in elements. Its optional
`active_lanes` mask enables lanes from zero up to (but excluding) that count in
each warp. Omitting the mask activates all lanes. A block's thread count must
match `warps * threads_per_warp`. Each lane's flattened block-local thread
index is unraveled into the access shape before applying element strides.

Validation rejects unsupported versions, inconsistent dimensions, invalid
access metadata, arithmetic overflow, and manifests exceeding the analyzer's
documented limits. Reports are deterministic for identical input.

## Run

```sh
cargo run --offline --manifest-path projects/triton-kernel-trace-analyzer/Cargo.toml -- projects/triton-kernel-trace-analyzer/fixtures/contiguous.json
```

The CLI emits JSON by default. Use `--format text` for a concise human-readable
report. Synthetic fixtures cover contiguous, strided, masked, and misaligned
accesses. With their common geometry, strided access has the lowest useful-byte
efficiency, misaligned access is less efficient than aligned contiguous access,
and the masked contiguous access retains full sector utilization.
