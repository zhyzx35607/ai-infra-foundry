# OCI Registry Auth Analyzer

Offline analysis of `WWW-Authenticate` challenge sequences. The library parses bounded Basic and Bearer challenges, preserves repeated parameters, supports quoted-string escapes, validates repository scopes, and normalizes `push` to imply `pull`. Flow reports include stable diagnostics for malformed scopes, repeated singleton parameters, missing bearer scopes, unsupported schemes, and later grants that expand beyond an earlier grant for the same repository.

The JSONL CLI reads one object per line with a `headers` string array and writes one versioned JSON report per non-empty input line. Each report has `version`, input `line`, parsed `steps`, and `findings`; step numbers refer to positions in that record's header array. Invalid JSON or an invalid record shape exits with status 2 and a diagnostic on stderr. It performs no network access.

```sh
cargo test --manifest-path projects/oci-registry-auth-analyzer/Cargo.toml --offline
cargo clippy --manifest-path projects/oci-registry-auth-analyzer/Cargo.toml --all-targets --all-features --offline -- -D warnings
cargo run --manifest-path projects/oci-registry-auth-analyzer/Cargo.toml --offline < projects/oci-registry-auth-analyzer/fixtures/flows.jsonl
```
