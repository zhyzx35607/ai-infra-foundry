# Streaming quantile sketch

A bounded deterministic priority sample for approximate quantiles. Memory is capped at the configured capacity; values must be finite. Merge requires equal capacities and combines retained entries in a stable priority order. This is intended for telemetry summaries where compact state and repeatable results are useful; rank error depends on the workload and sample capacity.

The binary format begins with `QSK1`, followed by a little-endian payload length and a versioned JSON payload. Decoding rejects unsupported versions, inconsistent counts, invalid numbers, and oversized/truncated payloads.

Run the JSONL workload runner with one configuration per line:

```sh
cargo run --manifest-path Cargo.toml --bin workload
```

Each record takes `seed`, `count`, and `distribution` (`uniform`, `skewed`, or `heavy_tail`); `capacity`, `shards`, and `quantiles` are optional. Output includes estimated and exact quantiles, normalized empirical rank error, and retained state size.
