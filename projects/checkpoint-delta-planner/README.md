# Checkpoint Delta Planner

`checkpoint-delta-planner` compares offline checkpoint snapshots whose tensor bytes are stored in separate files. It emits a deterministic range-level delta, estimates incremental storage and transfer costs, and verifies reconstruction from a base snapshot plus changed ranges.

## Snapshot manifest

A manifest is UTF-8 JSON with this shape:

```json
{
  "snapshot_id": "step-100",
  "tensors": [
    {
      "name": "layer.weight",
      "dtype": "float32",
      "shape": [2, 2],
      "byte_length": 16,
      "sha256": "<64 hexadecimal characters>",
      "file": "tensors/layer-weight.bin"
    }
  ]
}
```

`file` is relative to the manifest's directory. Tensor files contain the raw tensor bytes. The reader streams JSON through a fixed input-size limit and bounds tensor, dimension, and range metadata. It rejects duplicate tensor names, unsafe file paths, invalid hashes, inconsistent known dtype/shape sizes, and byte-length or content-hash mismatches.

## Compare and verify

```text
checkpoint-delta-planner compare BASE CURRENT \
  --chunk-size BYTES \
  --compression-ratio RATIO \
  --storage-bandwidth BYTES_PER_SEC \
  [--transfer-bandwidth BYTES_PER_SEC] \
  --restore-bandwidth BYTES_PER_SEC \
  [--output PATH]

checkpoint-delta-planner verify BASE CURRENT DELTA
```

Comparison partitions tensors into fixed-size chunks, including a possibly shorter final chunk. A target chunk is reused when a base chunk has the same byte length and SHA-256. When multiple base locations match, the planner selects the lexicographically earliest tensor name and then the lowest offset. Tensor and range records are sorted for stable output. Changed chunks reference their byte ranges in the current snapshot.

Verification checks the delta against both manifests, reads the declared source bytes, validates chunk hashes, reconstructs each target tensor in order, and checks the reconstructed SHA-256 against the target manifest. A failed integrity or metadata check returns a nonzero exit status.

## Cost model

`--compression-ratio` is an estimate from 0 (exclusive) through 1. It applies only to changed payload bytes, rounded up to whole bytes. No compression is performed. `stored_bytes` and `transfer_payload_bytes` report the estimated compressed changed payload. `transfer_bytes` includes that payload plus modeled delta metadata. `incremental_storage_bytes` has the same components. Restore bytes count the full logical target snapshot. Storage, transfer, and restore durations divide their respective byte totals by the configured bandwidths and round up to nanoseconds. Transfer bandwidth defaults to the storage bandwidth when omitted. These estimates exclude filesystem, hashing, and decompression overhead.

## Build and test

From the repository root:

```sh
cargo test --manifest-path projects/checkpoint-delta-planner/Cargo.toml
cargo clippy --manifest-path projects/checkpoint-delta-planner/Cargo.toml --all-targets -- -D warnings
```
