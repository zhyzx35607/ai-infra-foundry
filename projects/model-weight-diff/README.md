# model-weight-diff

A bounded-memory safetensors checkpoint inventory and comparison CLI. The tool reads tensor metadata from the safetensors header, then seeks to individual scalar values for numeric comparisons. Comparison reports separate missing, added, uniquely matched rename candidates, incompatible metadata, and numeric changes.

## Usage

```sh
cargo run --manifest-path projects/model-weight-diff/Cargo.toml -- fixture /tmp/checkpoints
cargo run --manifest-path projects/model-weight-diff/Cargo.toml -- compare /tmp/checkpoints/before.safetensors /tmp/checkpoints/after.safetensors --json --byte-limit 67108864
cargo run --manifest-path projects/model-weight-diff/Cargo.toml -- compare before.safetensors after.safetensors --sample-elements 1000
cargo run --manifest-path projects/model-weight-diff/Cargo.toml -- benchmark /tmp/synthetic.safetensors --tensors 1000
```

Supported scalar encodings include boolean, integer, F16, BF16, F32, and F64. FP8 encodings are inventoried and read as raw unsigned bytes because their variant-specific numeric encodings are not currently decoded.

The benchmark generates a synthetic checkpoint, scans its inventory, and reports payload throughput plus an estimate of inventory memory based on tensor count. It does not measure process RSS.
