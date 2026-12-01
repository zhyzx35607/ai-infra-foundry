# model-weight-delta

Offline streaming comparison for safetensors artifacts. It validates the header, shapes, dtype widths, byte ranges, and non-overlapping tensor payloads before comparing matching tensors in bounded chunks. Supported dtypes are BOOL, signed/unsigned 8/16/32/64-bit integers, F16, BF16, F32, and F64.

```sh
cargo run --manifest-path projects/model-weight-delta/Cargo.toml -- before.safetensors after.safetensors
cargo run --manifest-path projects/model-weight-delta/Cargo.toml -- before.safetensors after.safetensors --filter 'layer.'
cargo run --manifest-path projects/model-weight-delta/Cargo.toml -- before.safetensors after.safetensors --memory-limit-bytes 1048576 --max-elements 1000000
```

The CLI writes deterministic JSON to standard output. `--filter` selects tensor names containing the supplied string. The memory limit bounds the paired payload buffers, and the element limit is applied per tensor. Structural changes and resource-limit skips are returned as tensor statuses. Non-finite values are counted and identified in each tensor summary.
