# Reproducible Build Auditor

Compare two build output directories or supported archives (`.tar`, `.tar.gz`, `.tgz`, and `.zip`). Files are hashed in bounded chunks. Archives are read as streams and never extracted to disk. The default limits are 100,000 files, 8 GiB expanded content, and 4,096 bytes per path. Symbolic links and non-regular directory entries are rejected.

Run `cargo run --locked -- --before build-a --after build-b`. Add `--normalize-timestamps` or `--normalize-ownership` to ignore those metadata fields while comparing. Archive and directory entries are compared by canonical path, so input order does not affect results. Each invocation emits one JSONL record with an overall status and per-path size and SHA-256 evidence.
