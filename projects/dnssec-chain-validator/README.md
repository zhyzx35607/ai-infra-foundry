# Offline DNSSEC Chain Validator

This crate validates captured DNSSEC evidence without resolving names or opening network connections. It parses bounded DNSKEY, DS, and RRSIG presentation records, follows DS links from a supplied DNSKEY trust anchor to a target zone, checks signature validity windows, and emits deterministic JSON with one status per validated link.

Supported signature algorithms are RSA/SHA-256 (8), RSA/SHA-512 (10), ECDSA P-256/SHA-256 (13), and Ed25519 (15). Supported DS digest types are SHA-1 (1), SHA-256 (2), and SHA-384 (4); SHA-1 support is retained for captured legacy evidence. Unsupported algorithms and digests produce explicit outcomes. The validator covers DS and DNSKEY RRsets, which are sufficient to audit the trust chain; it does not fetch records, validate arbitrary application RRsets, or perform DNS resolution.

Evidence input is capped at 16 MiB and 100,000 records, and each record is capped at 65,535 bytes. It accepts standard zone fields with optional TTL and class, as well as shorthand records that omit both. Parenthesized DNSKEY public keys and RRSIG signatures may fold across lines:

```text
. 257 3 15 <base64-public-key>
example. 12345 DS 15 2 <hex-digest>
example. RRSIG DS 15 1 3600 200 10 12345 . <base64-signature>
example. 3600 IN DNSKEY 257 3 15 <base64-public-key>
example. RRSIG DNSKEY 15 1 3600 200 10 12345 example. <base64-signature>
```

The anchor argument is the five-field DNSKEY form. RRSIG timestamps accept Unix seconds or the zone-file `YYYYMMDDhhmmss` form; the CLI's current-time argument is Unix seconds in DNSSEC's 32-bit serial-time domain.

```sh
cargo run --manifest-path projects/dnssec-chain-validator/Cargo.toml -- \
  validate '. 257 3 15 <base64-public-key>' example. evidence.txt 100
```

The command prints a stable, pretty-printed JSON report. It exits 0 for a trusted chain, 2 for validation failure, and 1 for malformed input or usage errors. Validation is fully offline; all evidence must be supplied explicitly.

Run checks with:

```sh
cargo test --manifest-path projects/dnssec-chain-validator/Cargo.toml
cargo fmt --manifest-path projects/dnssec-chain-validator/Cargo.toml --check
cargo clippy --manifest-path projects/dnssec-chain-validator/Cargo.toml --all-targets -- -D warnings
```
