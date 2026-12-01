# otel-semantic-normalizer

An offline, bounded-memory JSONL transformer for migrating span attributes between explicitly versioned OpenTelemetry semantic-convention profiles. Migration files declare known source and target attributes, unique rule IDs, transformations, lossy-conversion metadata, and collision policy. Unknown attributes are preserved. Each diagnostic identifies the rule and records conflicting values when applicable.

Run a transformation with `cargo run --offline --manifest-path projects/otel-semantic-normalizer/Cargo.toml -- --migration projects/otel-semantic-normalizer/fixtures/v1-to-v2.json --input projects/otel-semantic-normalizer/fixtures/spans.jsonl --output /tmp/normalized.jsonl --diagnostics /tmp/diagnostics.json`. Add `--dry-run` to suppress transformed output while printing a deterministic summary to stderr. Without `--output`, transformed JSONL is written to stdout. Records are processed one at a time and output JSON objects use deterministic key ordering.

Verify with `cargo test --manifest-path projects/otel-semantic-normalizer/Cargo.toml --offline` and `cargo clippy --manifest-path projects/otel-semantic-normalizer/Cargo.toml --all-targets --offline -- -D warnings`.
