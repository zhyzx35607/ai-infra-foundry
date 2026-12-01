# oci-policy-engine

Evaluate OCI image manifests and image indexes against a local JSON policy. Evaluation makes no registry calls. Findings are sorted by source, code, and message, so JSON output is stable for identical input bytes.

```sh
cargo run --manifest-path projects/oci-policy-engine/Cargo.toml -- \
  --manifest projects/oci-policy-engine/fixtures/valid-manifest.json \
  --policy projects/oci-policy-engine/fixtures/policy.json --format json
```

The manifest follows OCI image manifest/index JSON. Child descriptors in an index carry `platform`; labels are checked against manifest `annotations`. Policy fields are optional: `allowed_platforms`, `digest_algorithms`, `max_manifest_bytes`, `max_layer_bytes`, `max_total_layer_bytes`, `required_labels`, `allowed_media_types`, `allow_digests`, `deny_digests`, and `expected_manifest_digest`. The expected digest is calculated over the exact input bytes, which lets CI pin a manifest without registry access. Descriptor digests are structurally validated; since this interface receives metadata rather than the referenced blob bytes, it cannot verify remote layer contents.

Exit status is 0 for pass, 1 for policy findings, and 2 for invalid arguments or unreadable/malformed JSON. `--format text` is the concise default; `--format json` emits the complete report.

## Verification

```sh
cargo test --manifest-path projects/oci-policy-engine/Cargo.toml --locked
cargo clippy --manifest-path projects/oci-policy-engine/Cargo.toml --all-targets -- -D warnings
```
