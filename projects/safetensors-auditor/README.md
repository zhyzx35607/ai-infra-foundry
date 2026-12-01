# Safetensors structural auditor

`safetensors-auditor FILE` reads the 8-byte length and bounded JSON header, seeks to determine total file length, and validates tensor metadata and payload ranges without reading tensor payloads. Output and failures are JSON. Limits for header bytes, tensor count, metadata bytes, and names are configurable through the library's `Limits` value.

Generate deterministic fixtures with `cargo run --locked --bin fixture-gen -- fixtures/generated`. The generator includes valid, malformed JSON, out-of-range, overlap, invalid-offset, unsupported-dtype, shape-mismatch, and truncated examples. Run `cargo run --locked --bin inspection-bench -- fixtures/generated/valid.safetensors` to report inspection time, header size, and payload bytes held in memory.

Supported scalar dtypes are BOOL, U8/I8/U16/I16/U32/I32/U64/I64, F8_E4M3/F8_E5M2, F16/BF16/F32/F64. Packed and opaque dtypes are rejected because their size semantics are not represented by scalar element widths.
