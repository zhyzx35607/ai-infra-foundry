# OCI Signature Policy Verifier

This crate verifies OCI and Docker schema-2 image manifests and indexes offline. It canonicalizes JSON with sorted object keys and compact encoding to compute the subject SHA-256 digest. It checks every referenced blob's byte size and digest, then recursively validates index members and their media types. Store referenced files alongside the manifest in `blobs/sha256/<lowercase-hex-digest>`; for `fixtures/image-manifest.json`, for example, the directory is `fixtures/blobs/sha256/`. Every config, layer, and child-manifest descriptor must have a corresponding blob. No registry access is performed.

The policy bundle is version 1 JSON with `repository`, `expires_at` (Unix seconds), `threshold`, `repository_scopes`, `trusted_keys`, and `signatures`. A trusted key has `key_id`, `identity`, and a standard-base64 32-byte Ed25519 `public_key`. A signature envelope has `version: 1`, `subject`, `repository`, `identity`, `key_id`, and standard-base64 `signature`. The signature binds all four string fields to the version using a domain-separated, length-prefixed message. The envelope identity must equal the identity bound to its trusted key, and its subject must equal the computed manifest digest.

Repository scopes match either an exact repository or descendants of a trailing `/*` prefix. The threshold counts distinct trusted key IDs with valid signatures. A missing expiry leaves authorization `unknown`; an elapsed expiry reports `expired`. The JSON report keeps structure, cryptographic validity, and policy authorization separate. The CLI sorts findings by code and message for stable output. It exits `0` for `authorized`, `1` for `rejected` or `unknown`, and `2` for malformed arguments, unreadable inputs, or structurally invalid content.

Run the test suite and the fixture verification with:

```sh
cargo test --manifest-path projects/oci-signature-verifier/Cargo.toml --all-targets
cargo run --manifest-path projects/oci-signature-verifier/Cargo.toml -- verify projects/oci-signature-verifier/fixtures/policy-bundle.json --manifest projects/oci-signature-verifier/fixtures/image-manifest.json
```
