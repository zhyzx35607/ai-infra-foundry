# checkpoint-transfer-planner

A bounded, streaming planner for checkpoint transfers. Manifests use SHA-256 chunk digests and normalized relative paths; planning compares manifests without opening checkpoint files, while verification rereads local files in bounded chunks to detect missing, truncated, or corrupt data.

## Build and test

```sh
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings
```

## JSONL interface

Each invocation emits one deterministic JSON object per line. Diagnostics go to stderr. `manifest` creates a manifest from a directory, `plan` compares source and destination manifests, and `verify` checks a manifest against local file streams. Consult `checkpoint-transfer-planner --help` for arguments and exit behavior.

Manifests are versioned JSON. Paths are relative to the scanned root, use `/` separators, and reject traversal or symlinks. Resource limits are explicit so large files are streamed and manifest growth is bounded.
