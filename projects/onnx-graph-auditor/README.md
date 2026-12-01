# ONNX graph auditor

This crate inspects the ONNX protobuf graph envelope without decoding or loading tensor payloads into an inference runtime. The wire reader skips unknown protobuf fields and applies a file-size, field-length, nesting, node-count, and value-count bound.

Build and check with `cargo test --locked` and `cargo clippy --locked --all-targets -- -D warnings`. Audit a model with `cargo run --locked --bin onnx-graph-auditor -- MODEL.onnx --json`. The JSON report contains stable diagnostic codes and graph paths. Omit `--json` for a human-readable summary.

Generate synthetic valid, malformed, adversarial-metadata, and 100,000-node fixtures with `cargo run --locked --bin fixture-gen -- fixtures`. Run the benchmark smoke command with `cargo run --locked --bin inspection-bench -- fixtures/large.onnx`. The large fixture is generated locally and is not committed.

The auditor validates graph names, dependencies and ordering, tensor shapes and initializer use. Operator coverage reports operator counts as present in the graph. It does not claim schema-level operator version validation because operator schemas vary by imported domain and opset.
