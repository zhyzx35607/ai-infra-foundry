# Image Filesystem Delta

Compares two unpacked filesystem trees without parsing image layers. Paths are normalized relative paths with `/` separators, inventory ordering and issue ordering are deterministic, and symlinks are recorded as links without following them. Regular files include SHA-256 digests. Repeated inode identities are reported as hard links to their first lexically visited path.

Unreadable entries and traversal limits are recorded in each inventory and mark it incomplete. Limits control entry count, directory depth, per-file hashing bytes, and total bytes hashed. A scan with content or traversal issues can still produce a useful partial comparison.

```sh
cargo run --manifest-path projects/image-filesystem-delta/Cargo.toml -- [--json] [--max-entries N] [--max-depth N] [--max-file-bytes N] [--max-total-bytes N] BEFORE AFTER
```

The JSON output includes both inventories, issues, and the normalized delta. The human summary ranks changes by absolute size delta, with path as a deterministic tie breaker.
