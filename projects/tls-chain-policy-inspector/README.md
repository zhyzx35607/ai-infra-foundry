# TLS Certificate Chain Policy Inspector

An offline X.509 inspector for a supplied server chain and an explicit set of trust roots. It does not open sockets, download intermediates, or consult system trust stores. The chain file and root file have separate roles; a chain must terminate at one of the configured roots.

```sh
cargo run --release -- --chain fixtures/leaf.crt --roots fixtures/root.crt \
  --hostname service.example --time 1735689600
```

`--time` is an optional Unix timestamp; if omitted, the current UTC time is used. `--min-rsa-bits` defaults to 2048, `--allow-sha1` opts into SHA-1 signatures, and malformed input/arguments exit with status 64. A policy failure prints JSON and exits 2; a fully passing chain exits 0. Output includes the effective policy, the path indexes, per-certificate subjects/issuers/validity/key and signature algorithms, issuer links, and findings. Input files are capped at 4 MiB and 64 certificates per invocation.

## Local verification

```sh
cargo test --offline
cargo fmt -- --check
cargo clippy --all-targets -- -D warnings
```

Integration tests generate their own root and leaf certificates, including a valid path, an expired leaf, a hostname mismatch, and a chain with an unrelated configured root.
