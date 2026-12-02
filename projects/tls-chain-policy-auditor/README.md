# TLS chain policy auditor

This command audits TLS server certificate paths offline using only certificates provided in local files. `rustls-webpki` checks signatures, validity windows, CA constraints, server-auth usage, and DNS/IP hostname matching. Trust is accepted only from `--anchor` inputs.

```sh
cargo run --manifest-path projects/tls-chain-policy-auditor/Cargo.toml -- \
  --leaf leaf.pem --intermediate intermediates.pem --anchor root.pem \
  --hostname service.example --at 2030-01-01T00:00:00Z
```

JSON output uses schema version 1 and SHA-256 fingerprints. Exit status is 0 for accepted policy, 1 for findings, and 2 for malformed input or I/O errors. Limits are configured with `--max-certificates`, `--max-depth`, and `--max-encoded-bytes`. The auditor makes no network requests.
