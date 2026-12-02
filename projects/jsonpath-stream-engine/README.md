# jsonpath-stream-engine

A version 1 JSONPath subset compiler and evaluator. Compilation produces a serializable query IR. The accepted syntax includes root paths, dotted and quoted fields, array indices, wildcards, recursive descent, Python-style array slices, and filters with typed JSON literal comparisons or existence checks. Filter paths support dotted fields and single-quoted bracket fields.

The evaluator reads from a capped serde streaming deserializer with explicit depth, input-byte, and match-count limits. It retains the current record as an ordered JSON value while evaluating a record, so memory is bounded by the configured input-byte cap plus the parsed tree and capped results; it does not provide constant-memory token-by-token path evaluation. The CLI accepts JSONL records and emits one structured JSON result per record. Results follow source order, including object member order preserved by serde_json's ordered map feature.

```sh
cargo test --manifest-path projects/jsonpath-stream-engine/Cargo.toml --locked
cargo clippy --manifest-path projects/jsonpath-stream-engine/Cargo.toml --all-targets -- -D warnings
cargo run --manifest-path projects/jsonpath-stream-engine/Cargo.toml -- compile '$.groups[*].members[?(@.score >= 8)].name'
cargo run --manifest-path projects/jsonpath-stream-engine/Cargo.toml -- eval '$..name' --stats < projects/jsonpath-stream-engine/fixtures/nested.jsonl
cargo run --manifest-path projects/jsonpath-stream-engine/Cargo.toml -- bench
```

The benchmark creates a fixed 10,000-record workload, compares query results with a separate tree traversal reference evaluator, and prints runtime counters. The integration tests also verify compiled IR shape, output parity, and byte-cap enforcement. Timing values vary by host; workload shape and result count are deterministic.
