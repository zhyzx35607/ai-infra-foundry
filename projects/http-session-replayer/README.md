# HTTP Session Replayer

An offline replay tool for sanitized HTTP request/response JSONL sessions. It never contacts an upstream service. Session format version 1 starts with a header line:

```json
{"schema_version":1,"kind":"http-session","canonicalization":{"selected_headers":["accept"],"sort_query":true},"metadata":{}}
```

Subsequent lines contain `id`, a request (`method`, absolute HTTP(S) `url`, `headers`, and UTF-8 `body`), a response (`status`, `headers`, and `body`), `elapsed_ms`, and metadata. Bodies are JSON strings and limited to 1 MiB each; files are limited to 64 MiB, records to 100,000, and a line to 2 MiB. Unknown fields, duplicate IDs, malformed headers, invalid status/timing, unsupported URLs, and oversized input are rejected.

URLs are lowercased by scheme/host, default ports are removed, dot path segments are normalized, and fragments/userinfo are rejected. Query sorting is controlled by the session header. Methods compare case-insensitively, selected header names are case-insensitive and values are trimmed/lowercased, and request bodies are compared by a stable FNV-1a fingerprint. Ambiguous canonical matches fail closed with a structured diagnostic. The fingerprint is for deterministic matching, not cryptographic integrity.

Built-in diagnostic sanitization redacts authorization, cookie, set-cookie, proxy-authorization, and x-api-key header values. Diagnostics use field names and fixed codes and never contain request values.

```sh
cargo run --manifest-path projects/http-session-replayer/Cargo.toml -- validate projects/http-session-replayer/fixtures/session.jsonl
cargo run --manifest-path projects/http-session-replayer/Cargo.toml -- summary projects/http-session-replayer/fixtures/session.jsonl
cargo run --manifest-path projects/http-session-replayer/Cargo.toml -- replay projects/http-session-replayer/fixtures/session.jsonl projects/http-session-replayer/fixtures/requests.jsonl
cargo test --manifest-path projects/http-session-replayer/Cargo.toml
cargo clippy --manifest-path projects/http-session-replayer/Cargo.toml --all-targets -- -D warnings
```
