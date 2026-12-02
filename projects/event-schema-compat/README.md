# Event Schema Compatibility Engine

A standalone Rust library and JSONL command-line tool for checking directional event schema compatibility. Schemas use a bounded JSON representation with record fields, primitive or union types, enums, defaults, and aliases.

Each input line is one JSON object. A comparison uses JSON-encoded schema strings:

```json
{"op":"compare","writer":"{\"type\":\"record\",...}","reader":"{\"type\":\"record\",...}"}
```

The operation may be omitted for `compare`. Matrix mode compares every writer and reader pair and returns deterministic results:

```json
{"op":"matrix","schemas":[{"name":"v1","schema":"{...}"},{"name":"v2","schema":"{...}"}]}
```

Each line yields one JSON result. Diagnostics and migration steps are stable machine-readable fields. The process exits nonzero if any input is malformed or any comparison is incompatible, making it suitable for deployment gates.

Fixtures demonstrate a safe additive evolution (`v1.json` to `v2.json`, with a default and nullable field) and an incompatible primitive change (`v1.json` to `v3-breaking.json`).

Run checks with:

```sh
cargo test --manifest-path projects/event-schema-compat/Cargo.toml
cargo clippy --manifest-path projects/event-schema-compat/Cargo.toml --all-targets -- -D warnings
```
