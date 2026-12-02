# HTTP Cache Policy Evaluator

An offline Rust library and JSON CLI for evaluating HTTP response storage and freshness against request/response metadata. It does not perform network requests.

Input is a JSON object with `context` (`private` or `shared`), `request` and `response` header maps, and optional `now` in HTTP-date format. Use `:status` in response headers when evaluating partial responses. Example:

```json
{"context":"shared","now":"Wed, 21 Oct 2015 07:28:00 GMT","request":{},"response":{"cache-control":"public, max-age=120","date":"Wed, 21 Oct 2015 07:27:00 GMT","etag":"\"rev-7\""}}
```

Run `cargo run --quiet -- [input.json]`; stdin is used when no path is supplied. The single JSON result includes cacheability, freshness, decision, current age, lifetime, remaining freshness, validators, and diagnostics.
