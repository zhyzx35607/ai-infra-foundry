# Merkle Sync Engine

Standalone Rust implementation of deterministic, versioned Merkle manifests for immutable key/value datasets. JSONL input records have the shape `{"key":"...","value":...}`. Keys are UTF-8 strings and duplicate keys are rejected. Ingestion is streaming from the reader and bounded by configurable record, key, value, and input-byte limits through the library API.

Leaf, internal-node, and empty-tree digests use SHA-256 with distinct `merkle-sync/v1` domains. Records are sorted by key before hashing. Each level groups at most the configured fanout (2 through 256), with the group cardinality committed into every internal digest. Manifest format version 1 stores records and level commitments so the full artifact is self-verifying.

CLI commands are `build INPUT OUTPUT --fanout 16`, `compare SOURCE TARGET [OUTPUT]`, `apply SOURCE PATCH OUTPUT`, and `inspect MANIFEST`. A comparison returns sorted put/delete operations and changed subtree commitments. Applying a plan verifies both source and target roots.

Run `cargo test --manifest-path projects/merkle-sync-engine/Cargo.toml` and `cargo clippy --manifest-path projects/merkle-sync-engine/Cargo.toml --all-targets -- -D warnings`. Run the seeded large-manifest benchmark with `cargo run --release --manifest-path projects/merkle-sync-engine/Cargo.toml --example seeded_large -- 250000`.
