# HTTP Cache-Key and Vary Analyzer

A bounded, offline JSONL analyzer for HTTP request/response traces. Each line is a record with `request` (`method`, `uri`, optional `headers`), `response` (`status`, optional `headers`), optional `id`, and optional `age_seconds`. Headers are arrays of `{ "name": "...", "value": "..." }`; arrays preserve duplicates. Names normalize case-insensitively. Maximum record size is 1 MiB and total headers per record is 256.

Run `cargo run --manifest-path Cargo.toml -- fixtures/traces.jsonl` from this directory or pipe JSONL to the executable. The single JSON output contains per-record decisions and explanations, groups keyed by method/URI plus Vary request values, observed key cardinality, Vary findings, and malformed-line diagnostics. Invalid bounded records are retained with diagnostics and marked uncacheable.

The decision model handles GET/HEAD defaults, explicit `public`, `private`, `no-store`, `no-cache`, max-age/s-maxage, Age and supplied age, Authorization shared-cache constraints, and request/response Cache-Control. It is diagnostic rather than a full RFC date, heuristic freshness, or intermediary policy implementation.
