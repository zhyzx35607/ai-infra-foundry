# Git Pack Index Inspector

A read-only, bounded parser for Git pack index version 2 files. It validates the index signature and version, monotonic and content-derived fanout tables, sorted object IDs, CRC entries, 32-bit and 64-bit offsets, exact table lengths, and the index SHA-1 checksum. Diagnostics identify the relevant byte offset.

The library reads at most `max_index_bytes + 1` bytes to detect and reject oversized inputs. Optional pack inspection seeks through object ranges and streams each range through CRC32 without materializing object payloads. It checks the PACK header, object count, offsets, and per-object CRCs.

```text
cargo run --manifest-path projects/git-pack-index-inspector/Cargo.toml -- \
  .git/objects/pack/pack-<hash>.idx \
  --pack .git/objects/pack/pack-<hash>.pack \
  --lookup 0123456789abcdef0123456789abcdef01234567
```

The CLI writes deterministic JSON to stdout. `--max-index-bytes`, `--max-pack-bytes`, and `--max-objects` configure resource limits. A lookup adds a `lookup` field containing the matching object entry, or `null` when absent. Without `--pack`, only the index is inspected.
