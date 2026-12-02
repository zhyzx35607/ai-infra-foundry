# Artifact Shard Integrity Verifier

Version 1 JSON manifests contain a non-empty `shards` array. Each shard has a relative `path`, byte `length`, and lowercase or uppercase 64-digit SHA-256 `sha256`. The parser caps manifests at 32 MiB, shard count at 100,000, path length at 4,096 bytes, and each shard at 1 TiB. Absolute paths, `.`/`..`, and non-normal path components are rejected. Files are canonicalized and required to remain beneath the canonical configured root.

Run `cargo run -- --manifest manifest.json --root ./artifact`. Exit status is 0 when all shards verify, 1 when any shard is absent or invalid, and 2 for invalid input. JSON output lists each shard as `verified`, `missing`, `mismatched`, or `malformed`. Shard contents are read incrementally in fixed 64 KiB chunks.

Merkle leaves are SHA-256 of `artifact-shard-leaf-v1\0 || u64be(path byte length) || UTF-8 path bytes || u64be(shard length) || raw 32-byte shard digest`. Input manifest order defines leaf order. Internal nodes are SHA-256 of `artifact-shard-node-v1\0 || left hash || right hash`; an odd final node is promoted unchanged. The empty-tree digest uses `artifact-shard-empty-v1\0`. The report omits the root unless every shard verifies.
