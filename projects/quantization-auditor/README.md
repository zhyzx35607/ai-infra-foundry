# quantization-auditor

Version 1 JSONL schema accepts one tensor object per nonblank line. Each object contains `schema_version`, `name`, `shape` (unsigned dimensions), `dtype`, optional `shared_weight`, optional `quantization` (`scales`, `zero_points`, optional signed `axis` and `storage_dtype`), and optional `observed_range` (`min` and `max`). Per-axis indices accept Python-style negative values.

The auditor reads metadata only. It never opens model weights. Reports are canonical JSON with sorted diagnostics. Exit code 0 means no error diagnostics, 2 means at least one error, and 1 indicates an input or execution failure.

```sh
cargo run --manifest-path projects/quantization-auditor/Cargo.toml -- projects/quantization-auditor/fixtures/valid.jsonl
```

The CLI supports `--max-line-bytes`, `--max-tensors`, and `--max-report-bytes` to bound input and output. `--min-severity error` emits only errors. Range and precision policies use `--max-abs-range`, `--allowed-storage-dtypes`, and `--require-quantization`.
