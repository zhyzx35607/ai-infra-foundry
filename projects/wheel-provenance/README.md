# Wheel Provenance Auditor

The auditor checks bounded ZIP structure, wheel metadata, `RECORD` hashes, and optional provenance claims. Supply `--provenance claims.json --trust-store trust.json` to verify Ed25519 signatures. The trust store is a JSON object mapping key IDs to base64url-encoded 32-byte public keys. Signatures use unpadded base64url and cover UTF-8 `subject`, `sha256`, and `builder` fields separated by newlines.

Without `--trust-store`, the CLI checks claim presence and wheel identity only. With it, malformed signatures produce `PROVENANCE_MALFORMED`, while failed verification or an untrusted key produces `PROVENANCE_SIGNATURE_INVALID`. Missing claims and identity mismatches retain their own finding codes.

Run `cargo run --manifest-path projects/wheel-provenance/Cargo.toml --bin fixture-gen -- projects/wheel-provenance/fixtures` to generate local examples. The generator writes `provenance-signed.json` and `provenance-invalid-signature.json` for its valid demo wheel, plus a matching `trust-store.json`.
