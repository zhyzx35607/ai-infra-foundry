# Git Pack Auditor

`git-pack-auditor` is a bounded, read-only diagnostic for SHA-1 Git packfiles and pack indexes. It validates pack v2/v3 structure and checksums, resolves offset and reference deltas, computes object IDs, verifies v1/v2 index table checksums and offsets, and walks commit, tag, tree, and parent references from supplied object IDs. Missing and unreachable objects are reported in deterministic JSON.

The library accepts configurable byte, object-count, and inflated-size limits. The CLI only opens pack and optional index files for reading.

```sh
cargo test --manifest-path projects/git-pack-auditor/Cargo.toml
cargo fmt --manifest-path projects/git-pack-auditor/Cargo.toml --check
cargo clippy --manifest-path projects/git-pack-auditor/Cargo.toml --all-targets -- -D warnings
cargo run --manifest-path projects/git-pack-auditor/Cargo.toml -- audit objects.pack --index objects.idx --root 0123456789abcdef0123456789abcdef01234567
```
