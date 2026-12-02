# Streaming embedding drift monitor

A small offline Rust JSONL tool that retains only per-coordinate Welford moments and a fixed norm histogram. Input rows are validated as finite, fixed-dimension numeric vectors (either bare arrays or `{"embedding": [...]}`). The sample limit and line-byte limit bound ingestion work; retained summary size depends on dimension and histogram bins, never row count.

Build a reference and evaluate a batch:

```sh
cargo run --manifest-path projects/embedding-drift-monitor/Cargo.toml -- reference 3 reference.jsonl reference.summary.json 100000
cargo run --manifest-path projects/embedding-drift-monitor/Cargo.toml -- evaluate reference.summary.json current.jsonl 30
```

The JSON report distinguishes `insufficient_evidence`, `stable`, and `drift_detected`. It reports the maximum per-dimension standardized mean shift (scaled by reference standard deviation) and the binned empirical CDF distance of vector norms. The default safeguards require 30 observations per summary; thresholds can be tuned through the library `Policy`. Histogram distance is deterministic but its resolution is limited by fixed bins and support. These are descriptive screening metrics, not inferential confidence intervals. CLI exits 0 for stable/insufficient evidence, 1 for detected drift, and 2 for invalid input/configuration.
