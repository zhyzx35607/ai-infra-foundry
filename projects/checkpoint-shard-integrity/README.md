# Checkpoint Shard Integrity

`checkpoint-shard-integrity` validates a versioned JSON manifest, checks whole-shard and assigned-range SHA-256 digests, and analyzes whether each tensor's logical byte range is covered exactly once. Tensor payloads are streamed through fixed-size buffers; they are never loaded into memory as a whole.

## Manifest version 1

The manifest contains unique shard IDs and relative file paths, unique tensor names and declared byte lengths, and assignments mapping a tensor byte range to a shard byte range. Both shard and assignment records carry lowercase SHA-256 digests. Ranges use a zero-based offset and positive length; the end is exclusive.

```json
{
  "format_version": 1,
  "shards": [
    {
      "id": "part-0",
      "path": "weights/part-0.bin",
      "size_bytes": 8,
      "sha256": "ef797c8118f02dfb649607dd5d3f8c7623048c9c063d532cc95c5ed7a898a64f"
    }
  ],
  "tensors": [
    {"name": "layer.weight", "size_bytes": 8}
  ],
  "assignments": [
    {
      "tensor": "layer.weight",
      "tensor_offset": 0,
      "shard": "part-0",
      "shard_offset": 0,
      "length": 8,
      "sha256": "ef797c8118f02dfb649607dd5d3f8c7623048c9c063d532cc95c5ed7a898a64f"
    }
  ]
}
```

The example digest is for the eight bytes `12345678`. The parser rejects unknown fields, unsupported versions, unsafe or repeated paths, duplicate identifiers, malformed digests, unresolved references, zero-sized objects/ranges, and arithmetic overflow. Assignments outside a declared tensor or shard remain reportable `out_of_range` coverage findings.

## Run an audit

```sh
cargo run --offline -- \
  --manifest ./checkpoint/manifest.json \
  --shard-root ./checkpoint \
  --concurrency 4 \
  --buffer-bytes 65536
```

The CLI writes a human summary to stderr and a JSON report to stdout. Use `--json report.json` to save the report. Exit status is 0 for a fully verified, finding-free audit, 1 when content or coverage findings remain, and 2 for invalid inputs or options.

`--concurrency` is limited to 256 readers and `--buffer-bytes` must be positive. Their product cannot exceed 64 MiB. Thus shard reads use at most the configured number of worker threads and I/O scratch buffers; report metadata and the manifest itself are held in memory. Shard paths are resolved beneath the configured root, and symlinks and non-regular files are rejected. Coverage findings inspect metadata only, while digest and I/O findings identify checks that read shard content. Missing, permission-denied, truncated, invalid-input, and other I/O errors are classified separately.

## Validate

```sh
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings
```
