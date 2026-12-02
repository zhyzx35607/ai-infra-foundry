# OCI Layer Composition Analyzer

A local-only analyzer for OCI image layouts. It reads `index.json`, manifest blobs, and config blobs, validates descriptor size and SHA-256 digests, and reports compressed layer reuse. It never fetches or executes images. Layer blobs themselves need not be present because this tool analyzes descriptor metadata only.

```sh
cargo run --offline -- --layout fixtures/shared --compare alpha beta
```

Limits default to 4 MiB per metadata document, 512 images, and 4096 layer descriptors. Override them with `--max-metadata-bytes`, `--max-images`, and `--max-layers`. Output is deterministic JSON; malformed or inconsistent metadata exits nonzero, while incomplete config metadata is reported in `diagnostics`.
