# model-artifact-index

A read-only scanner for local model deployments. It records normalized relative paths, sizes, modification timestamps, and streaming SHA-256 digests. Tensor files are never parsed. Hash reuse requires matching size and modification timestamp in the persisted index.

The initial metadata formats are Hugging Face `model.safetensors.index.json`, `pytorch_model.bin.index.json`, `config.json`, and `model_index.json`. The two shard-index formats are parsed into a typed `weight_map` plus optional metadata; config and model-index documents retain their JSON fields as typed maps. Shards referenced by `weight_map` are checked against scanned files, and unsafe or unresolved paths produce `missing_shard` diagnostics. Malformed or structurally invalid documents produce `malformed_manifest` diagnostics. Diagnostics use stable enum codes including `byte_limit`, `depth_limit`, `symlink_skipped`, `symlink_loop`, and `unreadable`.

`scan ROOT --index PATH --report PATH` creates/updates the cache and writes deterministic JSON with sorted paths, ordered manifest maps, and ordered diagnostics. Hashes stream in fixed-size chunks. An old hash is reused only when size and modification time match. The aggregate byte limit is checked before hashing each file, and directory traversal stops at the configured depth. `verify REPORT` reads the same typed report schema, exits 0 for reports without blocking diagnostics and 2 for incomplete reports. Symlinks are skipped by default. `--follow-symlinks` follows targets with canonical-directory loop detection.

Run checks with `cargo test --locked` and `cargo clippy --locked --all-targets -- -D warnings` from this directory.
