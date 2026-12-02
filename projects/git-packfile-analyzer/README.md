# Git Packfile Analyzer

Offline, read-only structural analysis for Git packfiles. The parser bounds pack bytes, object count, object size, and inflated bytes; checks pack v2/v3 headers, object headers, zlib streams, trailers, and optional v2 indexes. JSON includes per-object dependency findings and aggregate delta depth and reconstruction-work estimates. Work is a deterministic proxy equal to declared inflated instruction bytes; REF_DELTA references are reported unresolved because pack headers alone do not carry the referenced object's ID-to-offset mapping unless object reconstruction is performed.

```sh
cargo test --manifest-path projects/git-packfile-analyzer/Cargo.toml --offline
cargo fmt --manifest-path projects/git-packfile-analyzer/Cargo.toml -- --check
cargo clippy --manifest-path projects/git-packfile-analyzer/Cargo.toml --offline -- -D warnings
cargo run --manifest-path projects/git-packfile-analyzer/Cargo.toml -- inspect PACK [INDEX]
```
