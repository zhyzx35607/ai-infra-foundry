# Safetensors Shard Planner

A small Rust library and CLI for validating safetensors files, exposing tensor
payloads through memory-mapped byte slices, and planning subset loads across
shards.

The reader bounds the JSON header, validates supported dtypes and shape byte
counts, and checks that payload ranges are in bounds, non-overlapping, and
cover the payload. `SafeTensors::tensor_bytes` returns a slice borrowed from
the file mapping. Keep the source file unchanged while the reader is alive.

The shard index rejects duplicate tensor names across files. Plans resolve the
requested names exactly and sort shard and tensor ordering deterministically.
The reported I/O estimate is the sum of selected payload lengths. The mapped
file estimate counts full shard sizes, while peak materialized bytes bound the
selected payloads if they are copied into memory together.

## CLI

```text
cargo run --manifest-path projects/safetensors-shard-planner/Cargo.toml -- inspect model.safetensors
cargo run --manifest-path projects/safetensors-shard-planner/Cargo.toml -- validate model.safetensors
cargo run --manifest-path projects/safetensors-shard-planner/Cargo.toml -- plan --index shard-1.safetensors --index shard-2.safetensors --tensor embedding.weight --tensor layer.0.bias
cargo run --manifest-path projects/safetensors-shard-planner/Cargo.toml -- fixture ./synthetic-shards --seed 89
cargo run --manifest-path projects/safetensors-shard-planner/Cargo.toml -- verify --seed 89
```

Commands emit JSON to standard output and return a nonzero status on invalid
files, missing tensors, or invalid arguments.

## Tests

```text
cargo test --manifest-path projects/safetensors-shard-planner/Cargo.toml
```
