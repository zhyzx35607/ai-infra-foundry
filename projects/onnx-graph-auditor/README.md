# ONNX graph auditor

This crate inspects the ONNX protobuf graph envelope without decoding or loading tensor payloads into an inference runtime. The wire reader skips unknown protobuf fields and applies a file-size, field-length, nesting, node-count, and value-count bound.

Build and check with `cargo test --locked` and `cargo clippy --locked --all-targets -- -D warnings`. Audit a model with `cargo run --locked --bin onnx-graph-auditor -- MODEL.onnx --json`. Use `--max-file-bytes` and `--max-tensor-bytes` to configure input and raw tensor payload limits. The JSON report contains stable diagnostic codes, graph paths, inferred dimensions, and producer-consumer connectivity. Omit `--json` for a human-readable summary.

Generate synthetic valid, malformed, adversarial-metadata, shape-mismatch, and 100,000-node fixtures with `cargo run --locked --bin fixture-gen -- fixtures`. Run the benchmark smoke command with `cargo run --locked --bin inspection-bench -- fixtures/large.onnx`. The large fixture is generated locally and is not committed.

The auditor validates graph names, dependencies and ordering, tensor shapes and initializer use, and checks operators against its bundled ONNX schema index and each model's opset imports. Diagnostics distinguish unknown operators (`E_OP_UNKNOWN`), missing domain imports (`E_OPSET_MISSING`), and imported versions older than the indexed schema (`E_OPSET_UNSUPPORTED`). The schema index currently covers common standard-domain operators; other domains and standard operators absent from that index are reported as unknown.
