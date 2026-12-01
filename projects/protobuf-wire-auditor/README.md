# Protobuf Wire Auditor

Inspect raw Protocol Buffers wire streams without generated schemas. The parser exposes field numbers, wire types, encoded byte spans, varint and fixed-width values, and length-delimited payload lengths with bounded hexadecimal previews. Length-delimited payloads are recursively inspected on a best-effort basis; arbitrary bytes may look like valid fields, so the payload preview remains authoritative. Groups are reported as unsupported.

```sh
printf '\010\001' | cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml
printf '12020807' | cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml -- --hex
```

Options: `--hex`, `--max-bytes N`, `--max-depth N`, `--max-fields N`, and `--max-preview N`. Defaults are 16 MiB input, depth 16, 100,000 fields, and 32 preview bytes. Output is one deterministic JSON object; malformed streams produce `ok: false` and a nonzero exit status. Length-delimited framing is validated against the enclosing message boundary, and nested inspection shares the global field budget.
