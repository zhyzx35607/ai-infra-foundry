# model-artifact-manifest

A local content-addressed registry for model artifact inventories. A manifest records normalized UTF-8 relative paths, byte sizes, SHA-256 digests, and caller metadata. Files are hashed in fixed-size chunks. Symlinks are rejected during creation and diagnosed during verification.

The manifest identity is SHA-256 over deterministic JSON containing `format_version`, sorted metadata, and the sorted file entries. It excludes `content_id` itself. Metadata or file changes therefore produce a new immutable identity. Registry persistence uses a SHA-256 checksum over the registry payload and a synced temporary file followed by atomic rename.

```text
cargo run -- create MODEL_DIR --output manifest.json --registry registry.json
cargo run -- verify MODEL_DIR manifest.json
cargo run -- inspect manifest.json
cargo run -- compare old-manifest.json new-manifest.json
```

Commands emit versioned JSON. `verify` exits 0 for an exact inventory match and 1 when diagnostics are present. Invalid input or I/O failures exit 2. Optional metadata is a JSON object supplied with `create --metadata FILE`.

Run `cargo test` and `cargo clippy --all-targets -- -D warnings` from this directory.
