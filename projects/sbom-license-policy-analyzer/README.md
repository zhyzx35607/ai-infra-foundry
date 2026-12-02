# SBOM License Policy Analyzer

Reads SPDX JSON documents with `spdxVersion` and package arrays, and CycloneDX JSON documents with `bomFormat: "CycloneDX"` and component arrays. It emits stable JSON sorted by package URL or fallback identity. Components without a name are reported in `malformed`. Repeated identities are listed in `duplicates`.

License expressions support identifiers, `WITH` exceptions, parentheses, `AND`, and `OR`, with SPDX precedence (`AND` binds more tightly than `OR`). Normalization preserves expression structure and identifier spelling. Policy JSON contains optional `allow`, `deny`, and `review` arrays of exact identifiers. Deny takes precedence over review, which takes precedence over allow. An expression is allowed only when every license and exception identifier appears in `allow`. Unclassified or missing expressions are `unknown`. This is a policy compatibility check, not a legal interpretation of license obligations.

Run tests and strict linting with:

```sh
cargo test --manifest-path projects/sbom-license-policy-analyzer/Cargo.toml
cargo clippy --manifest-path projects/sbom-license-policy-analyzer/Cargo.toml --all-targets -- -D warnings
```

Run the CLI with an SBOM path or `-` for stdin. Pass `--policy POLICY.json` to classify identifiers:

```sh
cargo run --manifest-path projects/sbom-license-policy-analyzer/Cargo.toml -- --policy policy.json sbom.json
cat sbom.json | cargo run --manifest-path projects/sbom-license-policy-analyzer/Cargo.toml -- --policy policy.json -
```

Input size is limited to 16 MiB and individual license expressions to 4096 bytes. The JSON output has schema version 1, component decisions and explanations, malformed records, duplicates, and decision counts.
