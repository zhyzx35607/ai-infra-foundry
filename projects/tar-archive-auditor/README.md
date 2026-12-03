# Bounded TAR Archive Safety Auditor

This crate reads a TAR stream and emits a deterministic JSON inspection report. It never creates extraction paths or writes archive members. A report includes validated entries, structured findings, and an extraction plan only when the entire inspected archive is safe.

```sh
cargo run --manifest-path projects/tar-archive-auditor/Cargo.toml -- --archive archive.tar
cargo test --manifest-path projects/tar-archive-auditor/Cargo.toml
cargo clippy --manifest-path projects/tar-archive-auditor/Cargo.toml --all-targets -- -D warnings
```

The CLI accepts an archive path directly or with `--archive`; use `-` to read standard input. It accepts `--max-entries`, `--max-archive-bytes`, `--max-expanded-bytes`, `--max-metadata-bytes`, `--max-path-bytes`, and `--max-path-depth` to set inspection limits. Defaults are 100,000 TAR headers, 16 GiB of archive input, 1 TiB of declared entry data, 1 MiB of extension metadata, 4,096 path bytes, and 128 path components.

The parser validates V7 and ustar headers, checksums, entry sizes, and PAX `path`, `linkpath`, and `size` overrides. It also parses global PAX and GNU long-name and link records within the metadata limit. Regular files, directories, and lexically safe symbolic and hard links can appear in a plan. Absolute or traversing destinations and link targets, duplicate or conflicting paths, resource-limit violations, truncated records, sparse metadata, unknown PAX keys, and unsupported entry types prevent a safe plan. Exit status is 0 for a safe archive, 2 for an unsafe or malformed archive, and 1 for usage, input, or output errors. Inspection does not extract entries, including when the archive contains hazards.
