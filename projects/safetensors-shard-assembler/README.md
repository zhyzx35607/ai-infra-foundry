# SafeTensors shard assembler

Validates a Hugging Face SafeTensors index and builds a deterministic tensor-to-shard plan. It reads the bounded JSON manifest and each referenced shard's 8-byte header length plus header JSON; it never reads payload bytes or modifies source files. Header metadata is checked against index ownership and shape/dtype-derived byte lengths with checked arithmetic.

```sh
cargo run --manifest-path projects/safetensors-shard-assembler/Cargo.toml -- model.safetensors.index.json
cargo run --manifest-path projects/safetensors-shard-assembler/Cargo.toml -- model.safetensors.index.json --max-files 128 --max-tensors 500000 --max-manifest-bytes 8388608
```

The command emits a JSON report with stable diagnostic codes and a sorted plan. Exit status is 0 for a valid index, 1 for a report containing validation errors, and 2 for invalid CLI arguments. Limits cover manifest bytes, referenced shard count, indexed tensor count, individual shard header bytes and total shard size.
