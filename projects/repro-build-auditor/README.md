# Reproducible Build Auditor

Compare two build output directories or supported archives (`.tar`, `.tar.gz`, `.tgz`, and `.zip`). Files are hashed in bounded chunks. Archives are read as streams and never extracted to disk. The default limits are 100,000 entries, 8 GiB expanded content, and 4,096 bytes per path. Symbolic links and non-regular directory entries are rejected. Unsafe paths, duplicate paths, malformed entries, and inputs over the limits fail with a nonzero exit status.

Run `cargo run --locked -- --before build-a --after build-b`. Add `--normalize-timestamps` or `--normalize-ownership` to ignore those metadata fields while comparing. Archive file order is normalized by default. Use `--no-normalize-archive-order` to treat order changes as differences. Entries are matched by canonical path and the report includes each archived regular file's position, size, SHA-256 digest, and available metadata.

Each invocation emits one JSONL record. `identical` means no recorded entry differences, `normalized-identical` means only normalized metadata differs, and `differing` means file content, paths, or non-normalized metadata differs. The report includes raw and normalized difference flags with per-entry evidence. An input or limit error is written to standard error and exits nonzero.
