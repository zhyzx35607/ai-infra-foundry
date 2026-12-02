# model-bundle-validator

A bounded verifier for local model artifact directories. Schema version 1 records each regular file's normalized relative path, byte size, and SHA-256 digest; the canonical `artifact_id` hashes a version-tagged, length-delimited encoding of the sorted file and tensor inventories. JSON whitespace and object-key formatting do not affect identity.

The verifier streams file contents in 64 KiB chunks, rejects symlinks and non-regular files, and enforces configurable file-count and aggregate-byte limits. Diagnostics are sorted deterministically and distinguish missing, unexpected, and modified files. Tensor claims are explicit metadata: this tool checks their structural consistency and offers `compare_tensor_inventory` for comparison with metadata extracted by a format-aware reader. It does not infer tensor headers from opaque files.

```sh
cargo run --manifest-path projects/model-bundle-validator/Cargo.toml -- generate ./model > manifest.json
cargo run --manifest-path projects/model-bundle-validator/Cargo.toml -- verify ./model manifest.json
```

Verification prints JSON and exits 0 for a valid bundle, 1 for inventory differences, or 2 for invalid input, filesystem safety errors, or limits. Use `-` as the manifest path to read JSON from stdin. Generation currently emits an empty tensor inventory; callers can use the Rust library API to attach parsed tensor metadata.
