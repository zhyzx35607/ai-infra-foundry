# Prompt Flow Linter

`prompt-flow-linter` statically tracks configured untrusted sources through named variables and `{{name}}` template substitutions. It flags those flows when they reach system/developer message content or tool control arguments, and emits a deterministic path for each finding.

## Supported configuration subset

Input is UTF-8 JSON with these top-level fields (unknown fields are rejected):

```json
{
  "sources": {"request": {"line": 4}},
  "variables": {
    "prompt": {"template": "Question: {{request}}"},
    "quoted": {"sanitize": "quote", "input": {"template": "{{request}}"}}
  },
  "messages": [
    {"role": "user", "content": {"var": "prompt"}},
    {"role": "system", "line": 12, "content": {"template": "{{prompt}}"}}
  ],
  "tools": [
    {"name": "search", "line": 20, "arguments": {"query": {"template": "{{request}}"}, "route": "search"}}
  ]
}
```

Expressions are a string literal, `{ "var": "name" }`, `{ "template": "text {{name}}" }`, or `{ "sanitize": "quote|escape|allowlist", "input": <expression> }`. Interpolations resolve a declared source or variable. Variables may refer to later variables. Cycles and unresolved names fail closed. Sanitizers explicitly wrap another expression; `quote` and `escape` retain taint but mark its path as sanitized, while `allowlist` removes taint. This models a declared trust boundary; teams must ensure runtime sanitizer behavior matches that declaration.

Messages support `system`, `developer`, `user`, and `assistant`. Tool arguments named `name`, `tool`, `route`, `recipient`, or `function` are control sinks; other tainted arguments receive a warning. Policies are `PFL001` (privileged instruction), `PFL002` (tool routing), and `PFL003` (tool argument). Optional `line` values give source locations; omitted locations default to line 1. Components identify the exact JSON field because JSON parsing does not preserve source spans.

Parsing is bounded to 1 MiB, 10,000 flow nodes, and 32 expansion levels. Malformed input, unknown fields, invalid roles, malformed templates, missing references, cycles, and exceeded bounds produce an error and exit status 2.

```text
cargo run --manifest-path projects/prompt-flow-linter/Cargo.toml -- --format json flow.json
cat flow.json | cargo run --manifest-path projects/prompt-flow-linter/Cargo.toml -- --format text
```

Findings are sorted by location, policy identifier, then data-flow path. Exit status is 0 for no findings, 1 when findings exist, and 2 for invalid input or invocation.

The `fixtures/` directory contains safe, indirect propagation, sanitizer, and unsafe routing examples.
