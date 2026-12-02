# OCI Layer Transfer Planner

A deterministic Rust library and CLI for validating bounded OCI metadata and estimating layer transfer work without contacting a registry or downloading blobs. The planner treats layer digests as content identities, applies the starting cache and resumable byte progress, then simulates images in the requested pull order under a bounded worker count and bandwidth cap.

## Scenario format

The CLI accepts a JSON scenario with `images` (each containing `name` and an OCI `manifest` object), `cache.digests` for initially cached layers, and `planner` settings. Planner settings include `concurrency`, `bandwidth_bytes_per_sec`, `max_retries`, optional `progress_bytes` keyed by digest, optional `cache_capacity_bytes`, and optional `pull_order`. A layer descriptor must have a supported media type, a lowercase `sha256:` digest with 64 hexadecimal characters, and a nonnegative size. Parsing is bounded and validates manifest and image-index descriptor metadata before planning. Config descriptors are validated but only layer blobs contribute to transfer estimates.

Run a scenario with:

```sh
cargo run --offline --manifest-path projects/oci-layer-transfer-planner/Cargo.toml -- \
  projects/oci-layer-transfer-planner/fixtures/shared-cache-progress.json
```

The CLI writes one stable JSON plan to stdout. Repeating the same input and options produces byte-identical output. `fixtures/image-index.json` is a standalone valid OCI image-index sample for library parser coverage; the CLI scenario format embeds manifests. `fixtures/malformed-descriptor.json` demonstrates rejection of an invalid digest.

## Hand-checked scenarios

`shared-cache-progress.json` starts with layer B (200 bytes) cached. Alpha needs A (100); beta reuses B and resumes C after 100 of its 300 bytes, so it needs 200; gamma reuses A and needs D (50). The aggregate remaining transfer is **350 bytes**. The total distinct layer size is 650 bytes, making the cache and resume savings explicit.

`cache-eviction.json` starts empty with a 300-byte LRU cache capacity and pulls alpha, beta, then gamma. Alpha transfers A+B (300 bytes). Beta reuses B and transfers C (300), evicting earlier entries as needed. Gamma then needs A (100) and D (50), for **750 aggregate transferred bytes**. The example shows how pull order and bounded cache capacity can make a shared layer require another transfer.

## Verification

```sh
cargo test --manifest-path projects/oci-layer-transfer-planner/Cargo.toml --offline
cargo clippy --manifest-path projects/oci-layer-transfer-planner/Cargo.toml --all-targets --offline -- -D warnings
```
