# Triton Kernel Trace Analyzer

This Rust library and CLI estimate launch geometry and global-memory access
behavior from bounded, versioned JSON manifests. The analyzer needs no GPU. For
each access it maps active lanes to byte addresses, counts fixed-size memory
transactions per warp, and reports useful-byte efficiency and attributable
counts.

## Manifest format

Version 1 requires `version`, `transaction_bytes`, `kernel`, and `accesses`.
Unknown fields are rejected. The following example describes four 32-lane
warps where each lane reads one contiguous 4-byte element:

```json
{
  "version": 1,
  "transaction_bytes": 32,
  "kernel": {
    "name": "contiguous_read",
    "warps": 4,
    "threads_per_warp": 32,
    "block_dims": [128, 1, 1],
    "grid_dims": [8, 1, 1],
    "launches": 1,
    "flops_per_program": 256
  },
  "accesses": [
    {
      "name": "input",
      "kind": "read",
      "element_bytes": 4,
      "base_offset_bytes": 0,
      "shape": [128],
      "strides": [1]
    }
  ]
}
```

`transaction_bytes` is the modeled transaction width in bytes and must be in
the range 1–4096. `kernel.block_dims` and `kernel.grid_dims` each contain three
dimensions. Their products give threads per block and programs per launch.
`warps * threads_per_warp` must equal the block thread count. `launches` must be
positive. `flops_per_program` is multiplied by the program count and launch
count to estimate total FLOPs.

Each access has a name, a `kind` of `read` or `write`, an
`element_bytes` width, a byte `base_offset_bytes`, a nonempty element `shape`,
and same-rank `strides` measured in elements. Tensor coordinates are unraveled
in row-major order. A lane's element offset is the dot product of those
coordinates and `strides`; its byte address is the base offset plus that
element offset multiplied by `element_bytes`.

The block's flattened thread index determines the lane address. Threads whose
index is beyond the access shape's element count have no access. The optional
`active_lanes` value activates lanes `[0, active_lanes)` in every warp. The
optional `lane_mask` is a boolean array with one value per lane in a warp. Its
pattern repeats for each warp. Omit both fields to activate every lane. A
manifest cannot specify both mask fields.

The model applies the same block-local addresses and base offset to every
program and launch. Grid dimensions and launch count scale transaction, byte,
and FLOP totals. The manifest has no program-ID-dependent offsets.

## Estimates and diagnostics

For each warp, the analyzer counts each distinct transaction-sized byte segment
touched by its active lane accesses. An element spanning a segment boundary
touches both segments. Useful bytes count distinct requested byte addresses
within each warp, so broadcast and repeated addresses count once in that warp.
The report preserves the 3D block and grid dimensions, warps, threads per warp,
launch count, programs per launch, and total program count. Per-access reports
include transactions per program, total transactions, active elements per
program, useful bytes, transferred bytes, and useful-byte efficiency.
Transferred bytes are transaction count multiplied by `transaction_bytes`.

The report's estimated global bytes sum transferred bytes across accesses.
Arithmetic intensity is estimated FLOPs divided by estimated global bytes. It
is zero when the estimated global-byte total is zero. The report includes the
launch count and a diagnostic with the number of launch events. Runtime and
device-specific latency are not modeled. Per-access diagnostics identify
inefficient accesses by name.

Identical input produces stable JSON output. Transactions are counted
independently by warp and access, then scaled by total programs, so the report
preserves attribution to the source access. Cache reuse is outside the model.

## Bounds

The CLI uses these defaults. Library callers can provide a `Limits` value to
`analyze_reader` or `analyze`.

| Limit | Default |
| --- | ---: |
| Manifest size | 1 MiB |
| Accesses | 128 |
| Threads per block | 1,024 |
| Programs across all launches | 1,000,000 |
| Elements per access shape | 1,000,000,000 |
| Rank per access shape | 8 |
| Threads per warp | 128 maximum |
| Transaction width | 4,096 bytes maximum |

Validation also checks the manifest version, nonempty names, positive element
widths, positive block and grid dimensions, shape dimensions, matching
shape/stride ranks, rank limits, lane-mask bounds, dimension products, address
calculations, and report arithmetic for overflow. Errors identify the invalid
field or exceeded limit.

## Run

Run JSON output, which is the default:

```sh
cargo run --offline --manifest-path projects/triton-kernel-trace-analyzer/Cargo.toml -- projects/triton-kernel-trace-analyzer/fixtures/contiguous.json
```

Select a concise text report with `--format text`. Use `-` as the manifest path
to read JSON from standard input. The CLI accepts one manifest path.

```sh
cargo run --offline --manifest-path projects/triton-kernel-trace-analyzer/Cargo.toml -- --format text projects/triton-kernel-trace-analyzer/fixtures/strided.json
```

The synthetic fixtures cover contiguous, strided, masked, and misaligned
accesses. With their shared block geometry, the strided fixture has the lowest
efficiency, the misaligned fixture is below the aligned fixtures, and the
contiguous and masked fixtures have full useful-byte efficiency.

## Verify

```sh
cargo test --manifest-path projects/triton-kernel-trace-analyzer/Cargo.toml --offline
cargo clippy --manifest-path projects/triton-kernel-trace-analyzer/Cargo.toml --all-targets --offline -- -D warnings
```
