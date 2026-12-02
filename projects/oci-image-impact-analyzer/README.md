# OCI Image Impact Analyzer

Offline comparison of supplied OCI image-index and manifest metadata. No registry access is performed. Input JSON has an `index` object, a `manifests` map keyed by manifest digest, and an optional `inventories` map keyed by manifest digest. Inventory values contain a `packages` array of `{ "name", "version" }` objects.

Run `cargo run --manifest-path projects/oci-image-impact-analyzer/Cargo.toml --offline -- --json projects/oci-image-impact-analyzer/fixtures/before.json projects/oci-image-impact-analyzer/fixtures/after.json` or replace `--json` with `--text`.
