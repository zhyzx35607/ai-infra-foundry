# Filesystem Journal Simulator

A deterministic model of metadata transactions, persistence phases, and crash recovery. It uses an in-memory key/value inode map and requires no filesystem image.

`JournalMode` supports `ordered`, `writeback`, and `data-journal`. A transaction is replayable only after its commit record persists; recovery applies committed operations in log order and reports incomplete transactions as discarded. `journal_occupancy` counts committed log records not yet checkpointed at the crash boundary.

Run `cargo test --offline` and `cargo clippy --offline --all-targets -- -D warnings` here. Example: `cargo run --offline -- --mode ordered --crash after-commit --transactions 4`.

Crash switches are `before-commit`, `after-commit`, `after-data`, `after-metadata`, and `after-checkpoint`. Output is a stable single-line summary suitable for scripts.
