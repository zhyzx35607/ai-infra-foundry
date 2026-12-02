# Model Shard Inspector

A standalone metadata auditor for distributed model checkpoints. It reads bounded JSON metadata and never opens tensor payload files. It accepts the normalized manifest format below and Hugging Face `weight_map` index files commonly used by PyTorch and Safetensors exports.

```json
{
  "format": "model-shard-inspector/v1",
  "shards": [{"name": "model-1.safetensors", "size_bytes": 32}],
  "tensors": [
    {"name": "layer.weight", "shard": "model-1.safetensors", "shape": [2, 4], "dtype": "F32", "size_bytes": 32}
  ]
}
```

Use `cargo run --manifest-path projects/model-shard-inspector/Cargo.toml -- inspect index.json` to inspect a manifest or `inspect -` to read stdin. Use `compare before.json after.json` to report added, removed, and changed tensor records. Reports are deterministic JSON. CLI inspection checks that each declared shard path exists as a regular file relative to the manifest directory. This uses filesystem metadata only and never opens shard contents. Inspection diagnoses duplicate tensor declarations, inconsistent mappings, missing shard files, missing or unreferenced declared shards, and tensor or shard size inconsistencies. Shape-derived sizes support common integer, floating-point, boolean, and 8-bit floating-point dtypes.

Index files contain tensor-to-shard mappings but generally do not describe per-tensor shape or dtype. Those properties are verified when present in the normalized manifest. The index parser derives expected shard coverage from referenced shard names. Normalized manifests should list every expected shard to report unreferenced or undeclared shards.

Verification commands:

```sh
cargo test --manifest-path projects/model-shard-inspector/Cargo.toml
cargo clippy --manifest-path projects/model-shard-inspector/Cargo.toml --all-targets -- -D warnings
```
