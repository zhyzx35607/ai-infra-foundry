# KV-cache layout and admission planner

This standalone Rust planner admits heterogeneous requests in input order and places each request on the feasible device with the least remaining capacity after placement. It reports the chosen device, rejection reason, block-rounded cache footprint, per-device free bytes, fragmentation, and utilization. Request placement is deterministic for a fixed input.

Input schema version 1 requires `schema_version`, model dimensions (`layers`, `kv_heads`, `head_dim`), `precision`, devices, and requests. Precision is one of `fp16`, `bf16`, `fp32`, `int8`, or `int4`. Each device supplies a unique `id`, total `capacity_bytes`, and optional `reserved_bytes`. Each request supplies a unique `id`, `prompt_tokens`, and `generation_tokens`. `block_tokens` defaults to 16 and `allocator_overhead_bytes_per_block` defaults to zero. Input is limited to 8 MiB, 1024 devices, and 100,000 requests. Cache size includes one key and one value tensor per layer and KV head. Each block footprint rounds the payload plus allocator overhead up to 256 bytes. Request allocation rounds total sequence tokens up to whole blocks.

```sh
cargo run -- plan --input configs/llama-7b.json
cargo run -- plan --input configs/llama-70b-gqa.json
cargo run -- plan --input configs/overcommitted.json
cargo run -- generate --seed 42 --requests 24 --devices 2 --capacity-bytes 4294967296
cat configs/llama-7b.json | cargo run -- plan
```

The generator uses a deterministic seeded PRNG and emits a placement report directly. Generated requests vary in prompt and generation lengths. Increase request count or reduce device capacity to compare admission rates under tighter capacity.
