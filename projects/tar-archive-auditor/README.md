# TAR Archive Auditor

`tar-archive-auditor` inspects an untrusted TAR stream and emits deterministic JSON without extracting or writing any archive member. It validates header checksums, bounds entry count, expanded payload bytes, extension metadata, path bytes, and path depth, and reports unsafe paths, links, duplicate destinations, conflicts, sparse metadata, and unsupported types.

```sh
cargo run --manifest-path projects/tar-archive-auditor/Cargo.toml -- --archive archive.tar
cargo test --manifest-path projects/tar-archive-auditor/Cargo.toml
cargo clippy --manifest-path projects/tar-archive-auditor/Cargo.toml --all-targets -- -D warnings
```

Supported entries are regular files, directories, and validated symbolic or hard links. PAX per-file path, link path, and size overrides and GNU long name and link records are parsed. Other PAX keys are reported as unsupported. GNU sparse records and global PAX headers are unsupported. Extraction plans contain only entries that pass the checks.
