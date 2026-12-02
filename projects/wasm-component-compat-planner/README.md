# WebAssembly Component Compatibility Planner

The planner compares two offline JSON manifests. The producer manifest lists functions it exports, and the consumer manifest lists functions it imports. The format is intentionally bounded to 256 interfaces, 1024 functions per direction and interface, 64 parameters, 16 results, nesting depth 16, and 128 record fields or variant cases. Names are ASCII identifiers up to 128 bytes. Unknown JSON fields are rejected.

Schema version 1 uses this shape:

```json
{
  "schema_version": 1,
  "version": "2.1",
  "interfaces": [{
    "name": "example:files",
    "capabilities": ["filesystem"],
    "imports": [],
    "exports": [{
      "name": "read",
      "capabilities": ["filesystem"],
      "params": [{"name": "path", "ty": {"kind": "string"}}],
      "results": [{"kind": "list", "element": {"kind": "u8"}}]
    }]
  }]
}
```

Types are `bool`, `u8/u16/u32/u64`, `s8/s16/s32/s64`, `f32/f64`, `string`, `list` with `element`, `record` with a `fields` object, `variant` with a `cases` object whose values are `null` or payload types, and `resource` with `name` and `ownership` (`owned` or `borrowed`). Function parameters are contravariant and results covariant. Record width and variant case-set evolution follow structural subtyping. Resource names and ownership must match exactly.

Run `cargo run --offline --manifest-path projects/wasm-component-compat-planner/Cargo.toml -- producer.json consumer.json`. Output is deterministic JSON. Exit codes are 0 for compatible plans, 3 for blockers, and 2 for invalid input.
