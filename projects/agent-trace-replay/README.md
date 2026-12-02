# Agent Trace Replay

A self-contained Rust library and CLI for bounded, versioned agent trace ingestion, schema validation, deterministic replay, first-event divergence reports, and causal slicing with redaction.

Each JSONL record is a version 1 event with a single `run_id`, contiguous one-based `seq`, optional prior `parents`, and a tagged `type`. Supported types are `message` (`role`, `content`), `tool_request` (`tool`, `input`, optional `retry_of`), `tool_result` (`request_seq`, `output`, optional `error`), and `cancel` (`request_seq`, optional `reason`). Results and cancellations must refer to an outstanding request and include that request in `parents`. Retry references must point to an earlier request. Parents must exist and precede the event. Defaults bound input to 100,000 events and 1 MiB per line.

```sh
cargo run --offline --manifest-path projects/agent-trace-replay/Cargo.toml -- validate trace.jsonl
cargo run --offline --manifest-path projects/agent-trace-replay/Cargo.toml -- replay trace.jsonl
cargo run --offline --manifest-path projects/agent-trace-replay/Cargo.toml -- compare left.jsonl right.jsonl
cargo run --offline --manifest-path projects/agent-trace-replay/Cargo.toml -- export trace.jsonl --from 4 --through 8 --redact api_key
```

Comparison reports the earliest differing event, including the first structured field path and both event values. Export adds transitive parent and request references needed by the selected range, retains original sequence IDs, redacts matching object keys recursively, and replaces oversized payload fields with a truncation marker. Export event and payload bounds are explicit CLI/API options.

Run `cargo test --manifest-path projects/agent-trace-replay/Cargo.toml --offline` and `cargo clippy --manifest-path projects/agent-trace-replay/Cargo.toml --offline --all-targets -- -D warnings`.
