# Binary Layout Analyzer

This standalone CLI computes deterministic field offsets, alignment, padding, and total record size for fixed binary records. It supports `bool`, signed and unsigned 8/16/32/64/128-bit integers, `f32`, `f64`, fixed-count arrays, nested records, and field-level `align` constraints.

```json
{
  "root": "Packet",
  "records": {
    "Header": {"fields": [
      {"name": "length", "type": "u16"},
      {"name": "flags", "type": "u8"}
    ]},
    "Packet": {"fields": [
      {"name": "kind", "type": "u8"},
      {"name": "header", "type": "Header"},
      {"name": "samples", "type": "u32", "count": 4},
      {"name": "trailer", "type": "u8", "align": 8}
    ]}
  },
  "profiles": {
    "wire": {"endianness": "big", "packing": 1, "max_alignment": 8},
    "host": {"endianness": "little", "packing": 8, "max_alignment": 8}
  }
}
```

Save the schema as `packet.json` and run:

```sh
cargo run --offline --manifest-path projects/binary-layout-analyzer/Cargo.toml -- packet.json
cargo run --offline --manifest-path projects/binary-layout-analyzer/Cargo.toml -- --record Packet --compare wire,host packet.json
```

Without a profile selector, the CLI lays out every profile in name order and compares every pair. `--profile NAME` selects one profile; `--compare LEFT,RIGHT` selects a pair. Input can also come from stdin. `--pretty` formats the JSON report across multiple lines.

Each profile reports a recursive layout with field `offset`, `size`, `natural_alignment`, `effective_alignment`, nested layouts, and `[offset, offset + size)` padding ranges. `padding_bytes` includes nested-record padding and accounts for repeated nested array elements. Packing and maximum alignment cap both natural and explicit field alignment; `align` raises the requested alignment before those caps. Record alignment is the maximum effective field alignment and total size includes tail padding. Endianness is included in the profile report and does not change offsets; comparisons mark when the profile endianness differs.

The JSON parser caps input at 1 MiB, nesting depth at 64, and total JSON nodes at 100,000. It also bounds record, field, profile, and layout expansion counts. Recursive records and arithmetic overflow produce structured diagnostics; packed fields whose offsets violate natural alignment produce layout warnings.
