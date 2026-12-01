# Quantized KV-cache layout planner

A deterministic Rust planner for mapping layer/head/sequence-block KV tensors into a bounded device address range. It compares contiguous and head-interleaved orderings, checks address arithmetic, rounds each block stride to the larger configured alignment, and reports payload, quantization metadata, padding, and capacity rejections.

Input JSON has `model` and `device` objects. Model fields are `layers`, `kv_heads`, `head_dim`, `sequence_blocks`, `block_tokens`, `format` (`fp16`, `bf16`, `int8`, or `int4`), and optional `metadata_group_elements` (default 128). Quantized groups add a 4-byte scale and 1-byte zero point. Device fields are `capacity_bytes`, `base_address`, `alignment_bytes`, and `region_alignment_bytes`.

```sh
cargo run -- plan --input layout.json
cargo run -- sweep --input layout.json --block-tokens 8,16,32 --formats int4,int8,bf16
cat layout.json | cargo run -- plan
cargo test
cargo clippy --all-targets -- -D warnings
```

The `sweep` command emits stable JSON rows for each size, format, and placement. Regions are emitted in logical layer/block/head iteration order, with their physical address determined by placement.
