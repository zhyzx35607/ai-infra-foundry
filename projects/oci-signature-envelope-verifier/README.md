# OCI Signature Envelope Verifier

This offline CLI checks an OCI-style artifact payload digest, verifies an Ed25519 signature using a supplied key, and evaluates the signer algorithm and artifact subject against a local policy. Cryptographic validity and authorization are reported independently. No registry or network access is used.

## Envelope format

The strict JSON object accepts exactly these fields:

```json
{
  "version": 1,
  "subject": "registry.example/team/image:1.0",
  "payload": {"digest": "sha256:<64 lowercase hex>", "size": 42},
  "signature": {"key_id": "release-key", "algorithm": "Ed25519", "value": "<base64 64-byte signature>"}
}
```

The signature is over the bytes `oci-signature-envelope-v1\0`, followed by four-byte big-endian length-prefixed UTF-8 values for key ID, algorithm, subject, and digest, followed by the payload size as an eight-byte big-endian unsigned integer. This binds both the signed payload reference and the identity and subject metadata against substitution.

The policy JSON contains `trusted_keys`, a map from key ID to `{ "algorithm": "Ed25519", "public_key": "<base64 32-byte raw Ed25519 public key>" }`, plus `allowed_algorithms` and `allowed_subjects` arrays of exact strings. The key must be supplied for cryptographic validation. Policy membership determines authorization after a valid signature.

Envelope input is limited to 1 MiB, policy input to 256 KiB, payload input to 1 GiB, and text values to 4096 bytes. Unknown JSON fields, unsupported versions, malformed digests, invalid base64, and wrong signature encodings fail parsing. The CLI outputs JSON with separate `parse`, `integrity`, `signature`, and `authorization` outcomes. Exit codes are 0 accepted, 1 verified rejection, and 2 input or operational error.

```sh
cargo run --offline -- --envelope envelope.json --payload artifact.tar --policy policy.json
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings
```
