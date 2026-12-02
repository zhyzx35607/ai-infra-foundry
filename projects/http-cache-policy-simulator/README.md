# HTTP cache policy simulator

Deterministic, offline HTTP cache policy model. Run a JSON scenario from stdin with `cargo run --manifest-path projects/http-cache-policy-simulator/Cargo.toml --offline < projects/http-cache-policy-simulator/fixtures/fresh.json`.

Response directives include `max_age`, `s_maxage`, `no_cache`, `no_store`, `must_revalidate`, `stale_while_revalidate`, and `stale_if_error`. Requests carry a simulated timestamp and optional `no_cache`, `max_age`, `min_fresh`, and `max_stale` directives. `shared_cache` enables `s_maxage` precedence. A validator match models a 304 response and resets stored age. Results include the decision, lifetime, current age, decision rule, and hit/revalidation/origin-fetch totals.
