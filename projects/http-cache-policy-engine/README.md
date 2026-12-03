# HTTP Cache Policy Engine

This offline Rust tool evaluates whether a stored HTTP response is fresh for a request, may be served stale, or needs validation or an origin fetch. It calculates corrected current age from request, response, and current Unix timestamps, applies shared-cache freshness rules and request constraints, and reports stable decision and reason codes. Relevant malformed headers are retained as bounded diagnostics.

Replay input is JSON Lines: each nonempty line is one independent exchange with integer `request_time`, `response_time`, and `now` fields, plus `request_headers` and `response_headers` objects whose values are strings. Timestamps are Unix seconds. The supplied response is the stored candidate being evaluated; the runner does not maintain a cache across lines. An optional integer `revalidation_status` (100–599) supplies the origin status after a conditional request; it is accepted only when the decision includes a conditional request. The revalidation overlay reports whether a 304 reused the stored representation, a 2xx replaced it, or a failure allowed `stale-if-error` fallback.

```sh
cargo run --offline --manifest-path projects/http-cache-policy-engine/Cargo.toml < projects/http-cache-policy-engine/fixtures/replay.jsonl
```

The CLI emits one JSON object per exchange with the decision, reason code, explanation, age and lifetime, optional conditional validator, parser diagnostics, and optional revalidation outcome. Its final JSON object summarizes cache hits (including successful 304 reuse and stale-if-error fallback), stale responses served, conditional requests, direct origin fetches, revalidation outcomes, decisions, and reason-code counts. Bypass decisions count as direct origin fetches; conditional requests are counted separately; an `only-if-cached` miss is counted separately without an origin request. Sum `revalidations` and `origin_fetches` to count modeled origin requests. Input is bounded to 1 MiB per line and 10,000 exchanges. The fixture covers fresh and stale responses, ETag revalidation (304/200/503), `stale-if-error`, request `no-cache`/`max-stale`/`only-if-cached`, `must-revalidate`, shared-cache `s-maxage`, conflicting duplicate directives, and malformed metadata.

```sh
cargo test --offline --manifest-path projects/http-cache-policy-engine/Cargo.toml
cargo clippy --offline --manifest-path projects/http-cache-policy-engine/Cargo.toml --all-targets -- -D warnings
```
