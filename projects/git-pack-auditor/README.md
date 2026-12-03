# Git Pack Auditor

`git-pack-auditor` is a bounded, read-only diagnostic for Git packfiles and pack indexes. It validates pack v2/v3 structure and checksums, resolves offset and reference deltas, computes object IDs, verifies v1/v2 index ordering, fanout tables, checksums, per-entry CRCs, and object-to-offset associations, then walks commit, tag, tree, and parent references from supplied object IDs. It supports SHA-1 and SHA-256. With an index present, it infers the hash algorithm from the exact index layout and checksum material. Use `--hash` when auditing a pack without an index and its object format is SHA-256.

The library accepts configurable byte, object-count, and inflated-size limits. The CLI uses buffered file reads, caps pack and index input sizes, and reports stable JSON with inventory and reachability summary counts. The CLI only opens pack and optional index files for reading.

```sh
cargo test --manifest-path projects/git-pack-auditor/Cargo.toml
cargo fmt --manifest-path projects/git-pack-auditor/Cargo.toml --check
cargo clippy --manifest-path projects/git-pack-auditor/Cargo.toml --all-targets -- -D warnings
cargo run --manifest-path projects/git-pack-auditor/Cargo.toml -- audit objects.pack --index objects.idx --root 0123456789abcdef0123456789abcdef01234567
cargo run --manifest-path projects/git-pack-auditor/Cargo.toml -- audit objects.pack --roots-file roots.txt
cargo run --manifest-path projects/git-pack-auditor/Cargo.toml -- audit --pack objects.pack --hash sha256
```

The pack and index byte sizes, object count, per-object inflated size, and total inflated bytes are capped by `Limits`. The CLI reads root manifests as newline-separated object IDs, bounded to 128 MiB and the configured object-count limit. Roots are traversed through commit parents, trees, and tags. Output ordering is stable, so it can be consumed by scripts or compared between runs.
