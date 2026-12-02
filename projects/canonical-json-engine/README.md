# Bounded Canonical JSON Engine

This crate parses one JSON value under configurable byte, nesting, collection, and item limits, rejects duplicate object keys, emits deterministic compact JSON, and computes its SHA-256 digest.

The `canonical-json-engine` profile sorts object keys by their UTF-8 byte order, preserves array order, emits no insignificant whitespace, and uses JSON string escaping. Numbers are decimal values: trailing fractional zeroes and exponent notation are expanded, and negative zero becomes `0`. The serde_json number domain is supported, with exponent magnitudes beyond 308 reported as unsupported. Non-finite values, invalid syntax, duplicate keys, trailing data, and exceeded resource limits fail with an offset-bearing diagnostic.

```sh
printf '%s' '{"z":1.0,"a":1e2}' | cargo run --quiet --manifest-path projects/canonical-json-engine/Cargo.toml
cargo test --manifest-path projects/canonical-json-engine/Cargo.toml
cargo fmt --manifest-path projects/canonical-json-engine/Cargo.toml --check
cargo clippy --manifest-path projects/canonical-json-engine/Cargo.toml --all-targets -- -D warnings
```

The CLI emits one JSON object with only `canonical` (the canonical JSON text) and `sha256`; errors go to stderr with a nonzero exit status. Resource limits can be adjusted with `--max-bytes`, `--max-depth`, `--max-collection`, and `--max-items`.
