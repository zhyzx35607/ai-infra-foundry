# OCI Layer Composition Analyzer

This offline analyzer reads a local OCI image layout's `index.json`, referenced image manifests, and configs. It verifies SHA-256 or SHA-512 digests and descriptor sizes for those metadata blobs, then reports layer digest reuse without opening layer payloads or contacting a registry.

```sh
cargo run --offline --manifest-path Cargo.toml -- \
  --layout fixtures/shared --compare alpha beta
```

Run the command from `projects/oci-layer-composition-analyzer/`.

The report is deterministic JSON. `images[].unique_bytes` counts payloads used by that image and no other image in the analyzed fleet. The fleet's `deduplicated_bytes` is the unique layer payload size after digest-based reuse; `duplicate_bytes` is the reference size avoided. The `layers` array maps each layer digest to its referencing images and is ordered by duplicate bytes, largest first.

Comparison aligns unchanged digest sequences before classifying differences. It reports replacements as `changed`, and unmatched references as `added` or `removed`, so inserting a layer does not shift every later layer into a false replacement. `byte_delta` is the candidate image's total compressed layer descriptor size minus the baseline's.

Each metadata document is limited to 4 MiB by default, and all metadata reads together are limited to 64 MiB. The defaults also cap the layout at 512 image manifests, 4096 layer descriptors, and 8 nested indexes. Override these limits with `--max-metadata-bytes`, `--max-total-metadata-bytes`, `--max-images`, `--max-layers`, and `--max-index-depth`. Missing or inconsistent config rootfs details are returned as diagnostics; malformed documents, invalid descriptors, and digest or size mismatches fail with a nonzero exit status.

Run the high-signal CLI checks with:

```sh
cargo test --offline
```
