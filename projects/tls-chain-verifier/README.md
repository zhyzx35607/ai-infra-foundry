# Offline TLS chain verifier

`tls-chain-verifier` builds and validates TLS server certificate paths using only the leaf, supplied untrusted intermediates, and explicitly named trust anchors. It does not access the network. `rustls-webpki` performs certificate parsing, signature checks, validity checks, CA/basic-constraints and key-usage enforcement, and DNS/IP subject matching.

```sh
cargo run --manifest-path projects/tls-chain-verifier/Cargo.toml -- \
  --leaf fixtures/leaf.crt --intermediate fixtures/intermediate.crt \
  --anchor fixtures/root.crt --hostname service.example --at 2026-01-01
```

The command prints a JSON report. Exit status is 0 for valid, 1 for a validation failure, and 2 for malformed input or I/O errors. Bundle limits are configurable with `--max-certificates`, `--max-depth`, and `--max-encoded-bytes`. `--at` is an RFC 3339 timestamp, such as `2026-12-02T08:10:00Z`, for reproducible checks.

Generate local test fixtures with `fixtures/generate.sh`. The script creates a short-lived root and leaf plus expired, wrong-host, and non-CA issuer cases. Keep generated private keys local and do not distribute them.
