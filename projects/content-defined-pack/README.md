# Content-Defined Snapshot Packs

A local single-file snapshot store. Each snapshot manifest lists ordered SHA-256 chunk references and the total file length. Chunk objects are immutable and independently readable, so restoring a snapshot does not depend on an earlier file version.

Objects live at `STORE/objects/sha256/xx/<digest>`. Writers stage a complete, synced object below `STORE/tmp`, then publish it with an atomic hard link. An existing object is verified before it is treated as a deduplicated write. Restore and inspect verify every referenced object digest and length.

## Commands

```text
content-defined-pack snapshot STORE INPUT MANIFEST
content-defined-pack restore STORE MANIFEST OUTPUT
content-defined-pack inspect STORE MANIFEST
content-defined-pack gc --dry-run STORE MANIFEST...
content-defined-pack generate OUTPUT_DIR [--seed N] [--versions N]
content-defined-pack verify [--seed N] [--versions N]
```

The CLI uses 2 KiB minimum, 8 KiB target, and 32 KiB maximum chunks. `gc` reports unreferenced objects and reclaimable bytes without deleting data. `generate` creates deterministic insertion-heavy versions. `verify` checks byte-exact restore, chunk boundaries across read-buffer sizes, corruption rejection, recovery after a stale staged write, and deduplication against fixed 8 KiB chunks.

## Build and verify

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo run --release -- verify --seed 1808 --versions 100
```
