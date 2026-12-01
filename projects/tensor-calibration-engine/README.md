# Streaming Tensor Calibration Engine

This standalone Rust crate estimates per-tensor affine quantization plans from bounded activation samples. It supports min/max, interpolated percentile, and streaming histogram range strategies. The histogram uses fixed bin storage, checks count and bin arithmetic, rejects non-finite inputs, and merges deterministically by rebinning source-bin centers into the combined range. Percentile and histogram plans retain bounded samples up to `max_samples` to calculate reconstruction error.

The JSONL CLI reads one versioned record per line and writes one deterministic report per line. Example input:

```json
{"version":1,"tensor":"layer.0","samples":[-1.0,0.0,0.5,2.0],"config":{"bins":128,"max_samples":10000,"percentile":99.9,"bits":8,"symmetric":false},"strategy":"percentile"}
```

Run with `cargo run --manifest-path projects/tensor-calibration-engine/Cargo.toml`. Histogram merge preserves the total count and uses center-based rebucketing, so chunking can change approximate histogram boundaries. Min/max and percentile plans are invariant to chunk boundaries. Estimated error is measured against the bounded observed sample set.
