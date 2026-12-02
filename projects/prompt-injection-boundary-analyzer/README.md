# Prompt Injection Boundary Analyzer

A bounded static taint analyzer for prompt assembly and tool-routing code represented as JSON. It reports untrusted data reaching privileged instructions or executable tool arguments and includes deterministic source-to-sink paths.

## Build and run

```sh
cargo test --manifest-path projects/prompt-injection-boundary-analyzer/Cargo.toml --offline
cargo clippy --manifest-path projects/prompt-injection-boundary-analyzer/Cargo.toml --offline --all-targets -- -D warnings
cargo run --manifest-path projects/prompt-injection-boundary-analyzer/Cargo.toml --offline -- path/to/program.json
```

Pass `-` or omit the file only when piping JSON on standard input. Findings are emitted as compact JSON on stdout. Parse or analysis errors go to stderr and return a nonzero status.

## Prompt assembly IR, version 1

The input is a JSON object with `version: 1` and an ordered `nodes` array. Each node has an operation-specific schema below and a `loc` object with a source filename and 1-based line and column. Identifiers are single-assignment values. Values must be defined before use. The analyzer accepts at most 10,000 nodes, 8 MiB of JSON, and 64 KiB per string. Unknown fields and operations are rejected.

```json
{
  "version": 1,
  "nodes": [
    {"op":"source", "id":"request", "label":"HTTP request body", "trust":"untrusted", "loc":{"file":"agent.rs","line":4,"column":9}},
    {"op":"constant", "id":"prefix", "value":"Summarize: ", "loc":{"file":"agent.rs","line":5,"column":9}},
    {"op":"concat", "id":"prompt", "inputs":["prefix","request"], "loc":{"file":"agent.rs","line":6,"column":9}},
    {"op":"sink", "id":"system-message", "input":"prompt", "kind":"privileged_instruction", "label":"system message", "loc":{"file":"agent.rs","line":7,"column":9}},
    {"op":"sink", "id":"shell-command", "input":"request", "kind":"executable_tool_argument", "label":"shell.exec.command", "loc":{"file":"agent.rs","line":8,"column":9}}
  ]
}
```

Operations are:

- `source`: defines `id`, human-readable `label`, and trust `untrusted` or `trusted`. Only untrusted sources seed taint.
- `constant`: defines a trusted literal value. Its content is not scanned for keywords.
- `concat`: defines `id` as the union of taint from each ordered `inputs` value. This represents interpolation and message assembly.
- `function`: defines a named function with `params` and a previously defined `body` value. Function bodies refer to parameter identifiers; callers bind them to argument values.
- `call`: defines `id` by evaluating the named function body with `args`, then records a call path step. Functions are modeled as pure value transforms over explicit parameters.
- `sanitize`: defines `id` from `input`. A non-empty `barrier` name is an explicit policy assertion that taint is removed. The analyzer trusts this assertion and does not verify sanitizer semantics.
- `sink`: observes `input` at a privileged instruction or executable tool argument boundary. The `label` identifies the concrete boundary.

Nodes are processed in array order. A function declaration may appear before or after its call because declarations are indexed before evaluation, while a function body value must be available in that function's call environment. The IR has no implicit globals, control flow, loops, heap aliases, or parser for source languages. To represent a real program, a frontend must lower its data flow to this IR and mark provenance and sanitizer assertions accurately.

## Findings and policy

`privileged_instruction` and `executable_tool_argument` are high-severity sinks. Each finding is emitted per tainted source and sink pair and includes source and sink locations plus the shortest discovered path (ties are stable by node ID and source location). Rules are `TAINT_PRIVILEGED_INSTRUCTION` and `TAINT_TOOL_ARGUMENT`. Findings sort deterministically by sink location and ID, source ID, and rule. No finding is produced for trusted data or after a declared sanitizer barrier. Treating an explicit sanitizer as trustworthy is an input-model assumption that should be reviewed at the frontend boundary.

## Fixture coverage

The Rust tests exercise direct prompt injection, propagation through a helper function, trusted input, a sanitizer barrier, invalid data-flow references, and stable JSON output. `tests/fixtures/` contains CLI-ready examples.
