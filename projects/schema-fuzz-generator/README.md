# Schema fuzz generator

`schema_fuzz.py` is a dependency-free CLI for generating deterministic JSON request bodies from a scoped JSON Schema subset. It accepts object, array, string, integer, number, boolean, and null types, plus required/properties/items, enum/const, and common length, count, and numeric bounds. Unsupported keywords fail with a path-specific error instead of being silently ignored.

Generate versioned JSONL cases with a reproducible seed:

```sh
python3 projects/schema-fuzz-generator/schema_fuzz.py generate \
  projects/schema-fuzz-generator/fixtures/request.schema.json --seed 42 --output cases.jsonl
```

Each record includes a stable `case_id`, seed, validity marker, mutation category and path, and body. The baseline is schema-valid; the other records intentionally exercise field omission, type changes, boundaries, and nested array/object values.

Reduce a JSON value while preserving a simple caller predicate. Predicates use a dotted/indexed path, comparison operator, and JSON literal:

```sh
python3 projects/schema-fuzz-generator/schema_fuzz.py reduce failing-body.json \
  --predicate 'count >= 3' --schema projects/schema-fuzz-generator/fixtures/request.schema.json
```

With a schema, every accepted reduction remains schema-valid. Without one, the reducer can reduce arbitrary JSON values. The predicate grammar is intentionally small and does not evaluate Python code.
