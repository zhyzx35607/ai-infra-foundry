# Git Pack Auditor

`git-pack-auditor` is a bounded, read-only diagnostic for SHA-1 Git packfiles and pack indexes. It validates pack v2/v3 structure and checksums, resolves offset and reference deltas, computes object IDs, verifies v1/v2 index table ordering, checksums and object-to-offset associations, and walks commit, tag, tree, and parent references from supplied object IDs. Missing, duplicate, and unreachable object IDs are reported in deterministic JSON. SHA-256 repositories are not supported; Git's index format derives the checksum and object-ID widths from the repository hash algorithm, while this implementation supports the SHA-1 format only.

The library accepts configurable byte, object-count, and inflated-size limits. The CLI only opens pack and optional index files for reading.

```sh
cargo test --manifest-path projects/git-pack-auditor/Cargo.toml
cargo fmt --manifest-path projects/git-pack-auditor/Cargo.toml --check
cargo clippy --manifest-path projects/git-pack-auditor/Cargo.toml --all-targets -- -D warnings
cargo run --manifest-path projects/git-pack-auditor/Cargo.toml -- audit objects.pack --index objects.idx --root 0123456789abcdef0123456789abcdef01234567
cargo run --manifest-path projects/git-pack-auditor/Cargo.toml -- audit objects.pack --roots-file roots.txt
```

The pack and index byte sizes, object count, per-object inflated size, and total inflated bytes are capped by `Limits`. The CLI reads root manifests as newline-separated object IDs, bounded to 128 MiB and the configured object-count limit. Output ordering is stable, so it can be consumed by scripts or compared between runs.
