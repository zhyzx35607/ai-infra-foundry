# Tensor Weight Delta Inspector

Inspects safetensors checkpoint files and directories without loading tensor payloads for inventory. It compares tensor names, shapes, dtypes, and shard coverage; optional value sampling reads only selected fixed-width elements.

```sh
cargo run --manifest-path projects/tensor-weight-delta-inspector/Cargo.toml -- inventory checkpoint/
cargo run --manifest-path projects/tensor-weight-delta-inspector/Cargo.toml -- compare baseline/ candidate/ --sample 32 --sample-budget 4096 --atol 0.00001 --rtol 0.0001
```

Directories use `model.safetensors.index.json` when present, otherwise all top-level `.safetensors` files are scanned. Inventory parsing retains only a bounded JSON header (100 MiB maximum); tensor bytes are skipped by offset. Value samples are deterministic evenly spaced linear positions, bounded by a total read budget across each tensor pair. A sampled value is changed only when both `absolute_delta > atol` and `relative_delta > rtol`; non-finite pairs are always changed. Relative delta divides absolute delta by the larger absolute operand (zero when both are zero). Non-numeric or unsupported encodings are explicitly reported as skipped.

Reports use stable name ordering and include metadata, shard names, sampled/changed counts, maximum deltas, numeric policy, and index diagnostics. Supported sampled dtypes: F64/F32/F16/BF16, signed and unsigned 8/16/32/64-bit integers. Packed and boolean encodings are inventoried but not sampled.
