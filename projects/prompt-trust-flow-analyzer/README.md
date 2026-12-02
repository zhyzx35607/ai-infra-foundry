# Prompt Trust-Flow Analyzer

A bounded static taint analyzer for structured prompt assembly. It propagates explicitly labeled untrusted sources through concatenation and pure helper functions and reports source-to-sink paths at privileged instruction and executable tool argument boundaries. This is deterministic dataflow analysis, not semantic attack detection.

## Run

```sh
cargo test --manifest-path projects/prompt-trust-flow-analyzer/Cargo.toml --offline
cargo clippy --manifest-path projects/prompt-trust-flow-analyzer/Cargo.toml --offline --all-targets -- -D warnings
cargo run --manifest-path projects/prompt-trust-flow-analyzer/Cargo.toml --offline -- tests/fixtures/direct-injection.json
```

Input is version 1 JSON containing ordered `nodes` for `source`, `constant`, `concat`, `function`, `call`, `sanitize`, and `sink`, each with a 1-based `loc`. Sources declare `trust: untrusted|trusted`; sinks declare `kind: privileged_instruction|executable_tool_argument`. A non-empty sanitizer barrier explicitly asserts that the value is safe. Identifiers are single-assignment, references must be defined before use, and function bodies resolve explicit parameters. The analyzer limits inputs to 8 MiB, 10,000 nodes, and 64 KiB strings.

Findings are stable JSON and include rule, severity, source and sink locations, and a path through every propagation operation. Review frontends' provenance and sanitizer assertions; the engine analyzes the supplied model and does not inspect natural-language meaning.
