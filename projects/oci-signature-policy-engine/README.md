# OCI Signature Policy Evaluator

An offline evaluator for locally supplied OCI artifact signature and attestation metadata. It separates parsing and policy decisions from cryptographic verification: each signature envelope must carry `cryptographically_verified: true`, a result supplied by a verifier outside this crate. The evaluator never treats parsed signature bytes or identity claims as proof of validity.

Bundles and policies are strict JSON. Unknown fields, malformed SHA-256 digests, duplicate evidence IDs, control characters, oversized input, and excessive evidence counts are rejected. The bundle cap is 1 MiB; evidence is capped at 256 entries; individual strings are capped at 4096 bytes. Digests use the lowercase `sha256:<64 hex digits>` form.

A policy names trusted issuer/subject pairs, required attestation predicate types, and a minimum count of distinct trusted signers. Evaluation binds every signature and attestation to the artifact digest, rejects unverified or untrusted signatures, and reports deterministic accepted evidence references and explicit rejection reasons. It performs no network access.

Run the CLI with `oci-signature-policy --bundle BUNDLE.json --policy POLICY.json`. It writes a JSON decision to stdout and exits 0 for acceptance, 1 for a valid policy rejection, or 2 for malformed input/usage errors. The `fixtures/` directory contains one accepted case and focused rejection cases.
