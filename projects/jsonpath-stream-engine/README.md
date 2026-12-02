# jsonpath-stream-engine

A version 1 JSONPath subset compiler and evaluator. The accepted syntax includes root paths, dotted and quoted fields, array indices, wildcards, recursive descent, Python-style array slices, and filters with typed JSON literal comparisons or existence checks. Filter paths support dotted fields and single-quoted bracket fields.

The evaluator uses a serde streaming deserializer with explicit depth and byte caps, then retains the parsed JSON value tree during path evaluation. The CLI accepts JSONL records and emits one structured JSON result per record. Results follow source order, including object member order as supplied by serde_json's map representation.

```sh
cargo test --manifest-path projects/jsonpath-stream-engine/Cargo.toml --locked
cargo clippy --manifest-path projects/jsonpath-stream-engine/Cargo.toml --all-targets -- -D warnings
cargo run --manifest-path projects/jsonpath-stream-engine/Cargo.toml -- compile '$.groups[*].members[?(@.score >= 8)].name'
cargo run --manifest-path projects/jsonpath-stream-engine/Cargo.toml -- eval '$..name' --stats < projects/jsonpath-stream-engine/fixtures/nested.jsonl
cargo run --manifest-path projects/jsonpath-stream-engine/Cargo.toml -- bench
```

The benchmark creates a fixed 10,000-record workload, compares query results with a tree traversal reference, and prints runtime counters. Timing values vary by host. Workload shape and result count are deterministic.
