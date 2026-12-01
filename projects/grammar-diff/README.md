# grammar-diff

`grammar-diff` compares two constrained JSON Schema documents to identify directional changes in the values they accept. It reports JSON Pointer paths and classifies changes as breaking, widening, narrowing, or indeterminate.

## Supported subset

Schemas are objects containing one of `type` (`object`, `array`, `string`, `integer`, `number`, `boolean`, or `null`), optional `enum`, and type-specific properties. Objects support `properties`, `required`, and boolean `additionalProperties` (default `true`). Arrays require a single schema-valued `items`. `title` and `description` are ignored annotations. References, unions, bounds, patterns, formats, and all other keywords are rejected. Input is bounded to 10,000 schema nodes, depth 64, and 1,024 enum values per schema node.

For compatibility direction `old_to_new`, the analyzer asks whether values admitted by the old schema remain admitted by the new schema. `new_to_old` reverses this check. `--fail-on` accepts `breaking`, `widening`, `narrowing`, `indeterminate`, or `never`, and exits 1 when any reported classification meets or exceeds the selected threshold in that order. Invalid input exits 2.

## Usage

```sh
cargo run --manifest-path projects/grammar-diff/Cargo.toml -- old.json new.json --format json --fail-on breaking
cargo test --manifest-path projects/grammar-diff/Cargo.toml
cargo clippy --manifest-path projects/grammar-diff/Cargo.toml --all-targets -- -D warnings
```
