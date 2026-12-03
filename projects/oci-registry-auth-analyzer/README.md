# OCI Registry Auth Analyzer

Offline analysis of ordered `WWW-Authenticate` challenge fields. The library parses bounded Basic and Bearer challenges, preserves repeated parameters, handles quoted-string escapes, validates repository scopes, and normalizes repository actions. Flow reports diagnose malformed challenges and scope expansions between steps.

The JSONL CLI reads one object per line with a `headers` string array. It accepts a fixture path, `-` for stdin, or stdin when no path is supplied. Each non-empty input line produces one versioned JSON report. `scope_differences` contains normalized `previous_actions`, `requested_actions`, `added_actions`, and `removed_actions` for each repository across challenge steps. Action arrays are sorted for stable output. Invalid JSON or record shapes exit with status 2 and a line-numbered diagnostic on stderr. The analyzer performs no network access.

```sh
cargo test --manifest-path projects/oci-registry-auth-analyzer/Cargo.toml --offline
cargo clippy --manifest-path projects/oci-registry-auth-analyzer/Cargo.toml --all-targets --all-features --offline -- -D warnings
cargo run --manifest-path projects/oci-registry-auth-analyzer/Cargo.toml --offline -- projects/oci-registry-auth-analyzer/fixtures/flows.jsonl
```
