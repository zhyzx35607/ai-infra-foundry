# oci-layer-delta

Compare two local OCI image layouts and estimate what a client can reuse from a previously fetched image. The tool validates SHA-256 blob descriptors, selects a platform from image indexes, and inventories regular files from tar layers by normalized path and content digest. Layer archives are read as streams; gzip layers are decompressed while streaming and are never extracted.

```sh
cargo run --manifest-path projects/oci-layer-delta/Cargo.toml -- \
  projects/oci-layer-delta/tests/fixtures/base \
  projects/oci-layer-delta/tests/fixtures/next --platform linux/amd64
```

The report is stable JSON. `estimated_transfer_bytes` counts complete target layer blobs whose digest is absent from the base image; `reused_layer_bytes` and `deduplication_ratio` use the same layer-blob accounting. `base_unpacked_bytes`, `target_unpacked_bytes`, and `unpacked_size_delta_bytes` report the sizes of validated uncompressed layer tar streams, using the image config `rootfs.diff_ids` to verify each layer. `files` describes changed paths, while `reuse_plan` gives the ordered layer-level action. These are estimates for layer-aware clients: the tool does not contact a registry and does not claim that individual matching files can be fetched independently from an OCI registry.

`--platform` accepts `os/architecture[/variant]`. It is required when an index contains multiple platforms. A one-manifest layout accepts the default `auto` selector.

## Verification

```sh
cargo test --manifest-path projects/oci-layer-delta/Cargo.toml --locked
cargo clippy --manifest-path projects/oci-layer-delta/Cargo.toml --all-targets -- -D warnings
```
