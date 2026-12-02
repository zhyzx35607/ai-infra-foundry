# Resumable Multipart Object Upload State Engine

A standalone Rust state engine for resumable multipart uploads. It validates ordered part ranges, streams each part through an 8 KiB buffer with a configured size bound and SHA-256 verification, supports idempotent retries, reconciles stored bytes during recovery, and transitions uploads through open, completed, or aborted states. The JSON manifest is versioned and replaced atomically with file and directory synchronization.

Run package verification with:

```sh
cargo test --manifest-path projects/multipart-upload-engine/Cargo.toml
cargo clippy --manifest-path projects/multipart-upload-engine/Cargo.toml --all-targets -- -D warnings
```

Run the seeded fault harness with:

```sh
cargo run --quiet --manifest-path projects/multipart-upload-engine/Cargo.toml --bin fault-harness -- 363 /tmp/multipart-run
```

The harness uses a seed-derived part order and exercises retry, incomplete completion, checksum rejection, recovery, reconciliation, and successful completion. Its report is deterministic for the same seed.
