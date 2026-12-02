# S3-Compatible Multipart Upload Reconciler

This crate validates local multipart manifests and provider-neutral remote listings, then emits a deterministic dry-run plan. It has no storage SDK and performs no remote operations. An executor must independently enforce each action's listed preconditions before dispatch.

Input is JSONL. Each nonempty line contains one `manifest`, its `remote` upload listing, and a `stale_before` Unix timestamp. A part checksum is a 64-character hexadecimal SHA-256 digest. Part numbers are unique and in `1..=10000`; sizes must be positive. JSON lines are capped at 1 MiB and each remote listing at 100,000 uploads.

```sh
cargo run --manifest-path projects/multipart-upload-reconciler/Cargo.toml -- fixtures/deterministic.jsonl
cargo test --manifest-path projects/multipart-upload-reconciler/Cargo.toml --offline
cargo clippy --manifest-path projects/multipart-upload-reconciler/Cargo.toml --offline -- -D warnings
```

Plans include stable SHA-256 idempotency keys, explicit preconditions, conflicts, and orphan identities. A stale orphan can receive an abort action only if its full identity appears exactly once; missing manifest uploads, metadata disagreements, remote-only parts, and checksum or size mismatches are reported as conflicts.
