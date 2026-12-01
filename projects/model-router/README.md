# Model Router

This standalone Rust crate routes requests across a supplied endpoint snapshot. Schema version 1 declares endpoint context and output limits, input/output modalities, tool and JSON support, token prices, latency, and health. Requests declare corresponding capability requirements and optional cost and latency caps.

Eligible endpoints receive a weighted score over normalized estimated cost and latency plus a health penalty. Endpoint names break equal-score ties. Every decision includes candidates with score components and a stable map of endpoint exclusion reasons. Decisions are pure for the same snapshot and request.

Run tests with `cargo test --manifest-path projects/model-router/Cargo.toml --locked` and strict linting with `cargo clippy --manifest-path projects/model-router/Cargo.toml --all-targets --locked -- -D warnings`.

Generate JSONL endpoint and request records with `cargo run --manifest-path projects/model-router/Cargo.toml -- generate --count 32 > /tmp/router.jsonl`. Replay with `cargo run --manifest-path projects/model-router/Cargo.toml --locked -- replay --input /tmp/router.jsonl`. Without `--input`, replay reads stdin. Each line is a versioned `snapshot` or a `request` record, and the snapshot must precede requests. Output contains one structured decision per request followed by summary metrics.
