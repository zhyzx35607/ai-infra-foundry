# Rust Future Size Analyzer

`future-size` estimates the inline storage needed by compiler-generated async future states from a versioned, structured JSON description. It also reports fields retained over suspension points. It does not infer layouts from Rust source or claim allocator/heap payload sizes: producers must supply explicit target-specific layouts, normally extracted from compiler artifacts.

## Input schema (version 1)

The top-level object contains `schema_version: 1`, `future`, and optional `thresholds`. A future has a `name`, optional `source`, `await_points`, and `states`. Each await point has a stable `id` and optional `source`; each state has an `id`, optional `source`, and fields. A field has `name`, optional `source`, optional `live_across` (await point IDs), and one flattened layout:

* `{"kind":"scalar","size":8,"align":8}` supplies target-specific byte size and power-of-two alignment.
* `{"kind":"struct","fields":[...]}` lays out nested fields in declaration order, inserting padding and tail padding.
* `{"kind":"array","len":4,"element":{"kind":"scalar","size":1,"align":1}}` uses aligned element stride.
* `{"kind":"unknown","reason":"..."}` records unavailable layout. It makes the containing state size unknown; known sibling captures remain measurable.

`thresholds.state_bytes` and `thresholds.capture_bytes` emit findings at or above their nonzero limits. Unknown retained captures always produce an `unknown_capture_size` finding. Fields must use unique names within a state and reference declared await IDs. The parser rejects unknown keys, unsupported versions, invalid alignments, duplicate IDs, input over 4 MiB, more than 100,000 fields, and layout nesting deeper than 64. JSON reports are sorted deterministically; sizes count inline storage and exclude allocator headers, heap allocations, and compiler-specific discriminant overhead unless represented as fields.

## Usage

```sh
cargo run --offline --manifest-path projects/rust-future-size-analyzer/Cargo.toml -- projects/rust-future-size-analyzer/tests/fixtures/service_future.json
```

Pass `-` to read JSON from standard input. Output is stable pretty-printed JSON; malformed input exits with status 2 and a diagnostic on stderr.
