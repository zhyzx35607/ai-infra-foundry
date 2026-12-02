# Protobuf Wire Auditor

Inspect raw Protocol Buffers wire streams without generated schemas. The CLI emits field numbers, wire types, encoded byte spans, varint values, fixed-width value types, and length-delimited payload lengths; it never emits payload-byte previews or fixed-width payload bytes. Length-delimited payloads and groups are recursively inspected when they fit within configured limits. Nested parsing is best-effort because arbitrary bytes may resemble valid fields.

```sh
printf '\010\001' | cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml
printf '12020807' | cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml -- --hex
cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml -- --input payload.bin
```

Options include `--input FILE`, `--hex` for textual hex on stdin, `--max-bytes N`, `--max-depth N`, `--max-fields N`, and `--max-payload-bytes N`. Defaults are 16 MiB input, depth 16, 100,000 fields, and 8 MiB per length-delimited payload. Output is deterministic JSON containing structural metadata and diagnostics only. Malformed streams produce `ok: false` and a nonzero exit status. Length-delimited framing is validated against its enclosing boundary, nested inspection shares the global field budget, and groups require matching end tags.
