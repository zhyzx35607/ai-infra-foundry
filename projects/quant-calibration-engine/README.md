# Streaming Tensor Quantization Calibration Engine

Reads one JSON workload per line from stdin and emits one JSON result per line. Workloads use `seed`, `distribution` (`uniform`, `normal`, or `outlier`), `count`, and `config`. Config fields are `method` (`min_max`, `percentile`, `histogram`), `quantization` (`symmetric`, `asymmetric`), `bits`, `max_samples`, `percentile` (default 99.9), and `bins` (default 2048).

Example:

```sh
printf '%s\n' '{"seed":42,"distribution":"outlier","count":10000,"config":{"method":"histogram","quantization":"asymmetric","bits":8,"bins":256,"max_samples":10000}}' | cargo run --manifest-path projects/quant-calibration-engine/Cargo.toml
```

`cargo run --manifest-path projects/quant-calibration-engine/Cargo.toml --release --example benchmark` runs a deterministic matrix over distributions, methods, and bit widths. The engine rejects non-finite samples, invalid widths, excessive histogram allocation, and sample streams exceeding the configured bound.
