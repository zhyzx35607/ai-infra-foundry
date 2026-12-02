# HTTP Cache Freshness and Revalidation Policy Engine

This crate evaluates stored HTTP responses with deterministic request, response, and current timestamps. It calculates RFC-style corrected current age with saturating arithmetic, then applies `s-maxage`, `max-age`, `Expires`, bounded `Last-Modified` heuristics, request freshness constraints, shared-cache `private` and `proxy-revalidate` rules, and stale allowances.

The bounded parser handles Cache-Control field values, Age, HTTP dates, ETags, and Last-Modified validators. It reports malformed metadata and oversized values; Cache-Control parsing keeps the first duplicate directive and diagnoses the conflict. Evaluations return stable decision and reason codes, any conditional validator request, explanations, freshness lifetime, current age, and diagnostics. `revalidation_outcome(status)` classifies a 304 response, a replacement 2xx response, or a failed validation.

The `http-cache-policy-engine` binary reads JSONL exchanges from stdin, emits one decision record per exchange, then a deterministic summary with hit, conditional revalidation, origin-fetch, stale-served, decision, and reason-code counts. It limits records to 1 MiB and a replay to 10,000 exchanges.

Verification: `cargo test --offline --manifest-path projects/http-cache-policy-engine/Cargo.toml` and `cargo clippy --offline --manifest-path projects/http-cache-policy-engine/Cargo.toml --all-targets -- -D warnings`.
