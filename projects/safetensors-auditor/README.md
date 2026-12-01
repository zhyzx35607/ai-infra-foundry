# Safetensors structural auditor

`safetensors-auditor [--json] [--checksum] [--index INDEX.json] [LIMITS] FILE_OR_DIRECTORY...` reads the 8-byte length and bounded JSON header, seeks to determine total file length, and validates tensor metadata and payload ranges without reading tensor payloads. Directory scans recurse in lexicographic path order and include `.safetensors` files. JSON output is a stable per-file summary with stable diagnostic codes, offsets, and ranges. Structural range defects are reported together. `--checksum` computes an FNV-1a 64-bit checksum per tensor using a fixed-size streaming buffer. `--index` validates the index `weight_map` against the inspected shard filenames and tensor ownership.

Limits are configurable through `Limits` or the CLI flags `--max-file-bytes`, `--max-header-bytes`, `--max-tensors`, `--max-dimensions`, and `--max-metadata-bytes`. Tensor names are bounded by the library's `max_name_bytes` limit. `--fail-on` accepts `never`, `duplicate`, or `error`, with `error` as the default.

Fixtures are checked into `fixtures/generated/`; regenerate them with `cargo run --locked --bin fixture-gen -- fixtures/generated`. The set includes valid, malformed and truncated JSON, out-of-range, overlap, invalid-offset, unsupported-dtype, shape-mismatch, integer overflow, malformed metadata, truncated payload, and hostile header size examples. Run `cargo run --locked --bin inspection-bench -- fixtures/generated/valid.safetensors` to report inspection time, header size, and payload bytes held in memory.

Supported scalar dtypes are BOOL, U8/I8/U16/I16/U32/I32/U64/I64, F8_E4M3/F8_E5M2, F16/BF16/F32/F64. Packed and opaque dtypes are rejected because their size semantics are not represented by scalar element widths.
