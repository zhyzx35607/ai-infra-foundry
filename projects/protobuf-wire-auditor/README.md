# Protobuf Wire Auditor

Inspect raw Protocol Buffers wire streams without generated schemas. The parser exposes field numbers, wire types, encoded byte spans, varint and fixed-width values, and length-delimited payload lengths with bounded hexadecimal previews. Length-delimited payloads and groups are recursively inspected when they fit within configured limits. Payload bytes are never emitted in full. A preview is bounded and nested parsing is best-effort because arbitrary bytes may resemble valid fields.

```sh
printf '\010\001' | cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml
printf '12020807' | cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml -- --hex
cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml -- --input payload.bin
```

Options include `--input FILE`, `--hex` for textual hex on stdin, `--max-bytes N`, `--max-depth N`, `--max-fields N`, `--max-payload-bytes N`, and `--max-preview N`. Defaults are 16 MiB input, depth 16, 100,000 fields, 8 MiB per length-delimited payload, and 32 preview bytes. Output is deterministic JSON. Malformed streams produce `ok: false` and a nonzero exit status. Length-delimited framing is validated against its enclosing boundary, nested inspection shares the global field budget, and groups require matching end tags.
