# Prompt Template Expansion Provenance Tracker

A standalone Rust engine and CLI for bounded prompt expansion. It reports which template bytes or input values produced each output byte span, records transformations, and emits diagnostics for missing values, escaping, truncation, and unresolved conditional branches.

## Template syntax

- Interpolate a dotted JSON path with `{{ user.name }}`.
- Apply filters in order with pipes: `{{ user.name | trim | upper | html }}`. Supported filters are `upper`, `lower`, `trim`, `html`, `json`, `truncate(N)` (a UTF-8 byte limit at a character boundary), and `policy(label)` (which adds a policy annotation without changing the value bytes).
- Include another named template with `{{> header}}`. Include names are static; recursive include cycles emit a diagnostic and skip the recursive include.
- Branch on a dotted path with `{% if user.active %}...{% else %}...{% endif %}`. A missing condition emits an `unresolved_branch` diagnostic and leaves that conditional’s body unresolved (neither branch is emitted).

The language does not evaluate expressions or execute code. Variable paths, template inputs, include depth, output length, and parser complexity are bounded by the engine limits.

## CLI

```text
prompt-provenance \
  --template prompt.txt \
  --include header=header.txt \
  --data variables.json \
  --origins origins.json \
  --format json
```

`--include NAME=FILE` can be repeated. The data file is a JSON object. The optional origins file maps variable paths to origin objects, for example:

```json
{
  "user.name": {
    "source": "request.json",
    "pointer": "/user/name",
    "annotations": ["sensitive"]
  }
}
```

Use `--format annotated` for one compact line per provenance segment; each line includes output byte offsets, template line and column, input origin, transformations, policy annotations, and the segment text encoded as a JSON string. `-` reads a selected input from standard input. The default JSON format is deterministic and includes output, segments, and ordered diagnostics.

## Library

The `expand` function accepts named templates, an entry name, a JSON variables object, optional explicit variable origins, and resource limits. Output spans and input byte ranges use UTF-8 byte offsets. A variable segment retains the original input range through escaping and other filters, so a transformed output fragment remains auditable back to its value source.

## Verification

```sh
cargo test --manifest-path projects/prompt-expansion-provenance/Cargo.toml
cargo clippy --manifest-path projects/prompt-expansion-provenance/Cargo.toml --all-targets -- -D warnings
```

The `fixtures/` directory includes a CLI input that exercises nested inclusion, HTML escaping, missing variables, an unresolved conditional, and filter truncation. From the repository root, run:

```sh
cargo run --manifest-path projects/prompt-expansion-provenance/Cargo.toml -- \
  --template projects/prompt-expansion-provenance/fixtures/main.txt \
  --include footer=projects/prompt-expansion-provenance/fixtures/footer.txt \
  --include suffix=projects/prompt-expansion-provenance/fixtures/suffix.txt \
  --data projects/prompt-expansion-provenance/fixtures/variables.json \
  --origins projects/prompt-expansion-provenance/fixtures/origins.json
```
