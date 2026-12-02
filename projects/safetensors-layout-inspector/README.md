# Safetensors Layout Inspector

Offline Rust inspector for safetensors layout headers. It reads the 8-byte length prefix and bounded JSON header, then validates tensor offsets, supported dtype sizes, shapes, alignment, range bounds, overlaps, and payload coverage without reading payload data. Optional `--hash` streams each tensor through a fixed 64 KiB buffer.

Usage: `cargo run --offline --manifest-path projects/safetensors-layout-inspector/Cargo.toml -- inspect model.safetensors [--hash]` or replace `inspect` with `strict` (nonzero exit on any validation issue).
