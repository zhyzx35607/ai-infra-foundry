# Deterministic gRPC load-balancing simulator

This crate models client-side request routing over a bounded, timestamped event stream. It is an offline simulator, not a proxy. Events update endpoint health, measured latency, and connection readiness or submit requests. Ties in round-robin use input event order, least-request favors endpoint declaration order, and weighted-latency uses a stable endpoint-index tie-break.

Run a scenario with `cargo run --offline --manifest-path projects/grpc-load-balancing-sim/Cargo.toml -- simulate projects/grpc-load-balancing-sim/scenarios/healthy.json`. Strategies are selected in the scenario as `round-robin`, `least-request`, or `weighted-latency`. Retry budgets are per request and count additional attempts. The report attributes scheduled retries by request id, reports endpoint dispatch loads, completed request latency percentiles, and unavailable requests after retry exhaustion.

The JSON schema has `seed`, `strategy`, `endpoints`, and `events`. Endpoint weights must be positive. Request events accept `max_retries` and `retry_delay_ms`. All events at the same timestamp run in file order, while completions at that timestamp are applied before input events. Event streams are capped at one million events and 256 endpoints.

Run checks with `cargo test --offline --manifest-path projects/grpc-load-balancing-sim/Cargo.toml` and `cargo clippy --offline --manifest-path projects/grpc-load-balancing-sim/Cargo.toml --all-targets -- -D warnings`.
