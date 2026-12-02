# Protobuf Wire Auditor

Inspect raw Protocol Buffers wire streams without generated schemas. The CLI emits field numbers, wire types, encoded byte spans, varint values, fixed-width value types, and length-delimited payload lengths; it never emits payload-byte previews or fixed-width payload bytes. Length-delimited payloads and groups are recursively inspected when they fit within configured limits. Nested parsing is best-effort because arbitrary bytes may resemble valid fields.

```sh
printf '\010\001' | cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml
printf '12020807' | cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml -- --hex
cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml -- --input payload.bin
```

Options include `--input FILE`, `--hex` for textual hex on stdin, `--max-bytes N`, `--max-depth N`, `--max-fields N`, and `--max-payload-bytes N`. Defaults are 16 MiB input, depth 16, 100,000 fields, and 8 MiB per length-delimited payload. Output is deterministic JSON containing structural metadata and diagnostics only. Malformed streams produce `ok: false` and a nonzero exit status. Length-delimited framing is validated against its enclosing boundary, nested inspection shares the global field budget, and groups require matching end tags.

## Descriptor compatibility

Compare old and new Protocol Buffers descriptor JSON with a deterministic, path-qualified compatibility report. The parser accepts the JSON representation of a `google.protobuf.FileDescriptorSet` (`file`, `messageType`, `field`, `enumType`, `nestedType`) and normalized descriptor JSON (`package`, `messages`, `fields`, `enums`). Binary descriptor sets are rejected explicitly; convert them to JSON first.

```sh
cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml -- compare projects/protobuf-wire-auditor/fixtures/baseline.json --candidate projects/protobuf-wire-auditor/fixtures/breaking.json
cargo test --manifest-path projects/protobuf-wire-auditor/Cargo.toml
cargo clippy --manifest-path projects/protobuf-wire-auditor/Cargo.toml --all-targets -- -D warnings
```

Each finding has a stable `code`, `severity`, fully qualified `path`, actionable message, and nullable `old`/`new` field contexts. The parser caps each JSON input at 32 MiB, nesting at 128, and declarations at 200,000. Parse and resource-limit errors exit with status 2. Findings cover field-number reuse, removals, wire-family and requiredness changes, oneof changes, required field additions, and enum number reuse/removal/renumbering.
