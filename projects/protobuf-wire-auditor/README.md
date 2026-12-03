# Protobuf Wire Auditor

Inspect raw Protocol Buffers wire streams without generated schemas. The CLI emits field numbers, wire types, encoded byte spans, varint values, fixed-width value types, and length-delimited payload lengths; it never emits payload-byte previews or fixed-width payload bytes. Length-delimited payloads and groups are recursively inspected when they fit within configured limits. Nested parsing is best-effort because arbitrary bytes may resemble valid fields.

```sh
printf '\010\001' | cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml
printf '12020807' | cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml -- --hex
cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml -- --input payload.bin
```

Options include `--input FILE`, `--hex` for textual hex on stdin, `--max-bytes N`, `--max-depth N`, `--max-fields N`, and `--max-payload-bytes N`. Defaults are 16 MiB input, depth 16, 100,000 fields, and 8 MiB per length-delimited payload; requested depth is capped at 128. Output is deterministic JSON containing structural metadata and diagnostics only. Malformed streams produce `ok: false` and a nonzero exit status. Length-delimited framing is validated against its enclosing boundary, nested inspection shares the global field budget, and groups require matching end tags.

## Descriptor compatibility

Compare old and new Protocol Buffers descriptor sets with a deterministic, path-qualified compatibility report. The parser accepts binary `FileDescriptorSet` inputs, the JSON representation of a `google.protobuf.FileDescriptorSet` (`file`, `messageType`, `field`, `enumType`, `nestedType`), and normalized descriptor JSON (`package`, `messages`, `fields`, `enums`). Each input is capped at 32 MiB; binary descriptor framing is checked before decoding with limits of 1,000,000 wire fields, 200,000 declarations, and 128 nested descriptor records.

```sh
cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml -- compare projects/protobuf-wire-auditor/fixtures/baseline.json --candidate projects/protobuf-wire-auditor/fixtures/breaking.json
cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml -- compare baseline.pb --candidate candidate.pb
cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml -- compare projects/protobuf-wire-auditor/fixtures/baseline.json --candidate projects/protobuf-wire-auditor/fixtures/compatible.json
cargo run --manifest-path projects/protobuf-wire-auditor/Cargo.toml -- audit projects/protobuf-wire-auditor/fixtures/baseline.json --message example.v1.Record --input capture.bin
bash projects/protobuf-wire-auditor/fixtures-check.sh
cargo test --manifest-path projects/protobuf-wire-auditor/Cargo.toml
cargo clippy --manifest-path projects/protobuf-wire-auditor/Cargo.toml --all-targets -- -D warnings
```

The JSON report contains `old_to_new` and `new_to_old` results, each with a machine-readable `status`, a boolean `compatible`, and stable findings. Compare exits 1 when either direction has a breaking finding. Use `--allow-breaking` to emit the report with exit 0, or `--fail-on-breaking` to state the default explicitly. Each finding has a `code`, `severity`, fully qualified `path`, actionable message, and nullable `old`/`new` field contexts. Parse and resource-limit errors exit with status 2. Findings cover field-number reuse (including reuse of previously reserved numbers), removals, wire-family and cardinality changes, packed-option changes, oneof changes, required field additions, and enum number reuse/removal/renumbering. Packing changes are warnings because protobuf parsers accept packed and unpacked repeated primitive values.

`audit DESCRIPTOR --message FQ_MESSAGE --input WIRE_FILE` scans a captured message against one descriptor message and emits occurrence counts and observed wire types for every declared field, plus per-occurrence `unknown_field` and `wire_type_mismatch` findings. Repeated packable scalar fields accept wire type 2 as packed values. Descriptor JSON parsing retains reserved number ranges and oneof membership; binary descriptor sets and protoc JSON are supported.
