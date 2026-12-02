# Model Weight Shard Planner

Deterministic, content-independent placement planning for model tensor inventories. The planner estimates layout and metadata without reading tensor payloads.

## Inventory format

The first JSONL line is a strict versioned header. Each following line is one tensor record:

```jsonl
{"schema_version":1,"alignment_bytes":64}
{"name":"embedding.weight","dimensions":[32000,4096],"dtype":"bf16"}
```

Supported dtypes are bool/u8/i8, f8_e4m3/f8_e5m2, u16/i16/f16/bf16, u32/i32/f32, and u64/i64/f64. Dimensions may contain zero; products and byte counts are checked against `u64`. Names must be unique. Tensor starts are aligned within each shard.

## Commands

```sh
cargo test --locked
cargo clippy --all-targets -- -D warnings
cargo run --locked -- --input inventory.jsonl --shard-limit 2147483648 --strategy balanced > manifest.json
cargo run --release --locked --example benchmark -- 100000 1729
```

`sequential` preserves input order while rolling to a new shard when necessary. `balanced` uses deterministic decreasing-size first-fit placement with tensor-name tie breaks. Oversized tensors are listed in diagnostics; the CLI emits the manifest and exits with status 2 when any are present. Manifest placements are name-sorted and offsets identify the byte range within the selected shard. Diagnostics include internal alignment padding, unused shard capacity, byte skew, and fixed-size estimated index entries.
