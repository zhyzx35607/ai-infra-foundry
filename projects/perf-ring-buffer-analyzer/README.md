# perf-ring-buffer-analyzer

Offline analysis of version-1 perf-style ring-buffer capture metadata. The analyzer estimates queue occupancy and overrun counts from producer rate segments, a ring capacity, periodic drain cadence, and drain throughput. Manifest time is explicitly expressed in nanoseconds and rates in samples per second. Each interval applies producer arrivals first, then performs a drain when the interval boundary is reached. Integer numerator remainders preserve fractional sample throughput across intervals.

Input is bounded by 4 MiB, 32 JSON nesting levels, 100,000 producer segments, 100,000 loss records, a one-day duration, and one million drain events per analysis by default. Segments must be contiguous and cover the capture duration. Loss records provide observed lost counts for comparison with the model.

```sh
cargo test --offline --manifest-path Cargo.toml
cargo clippy --offline --manifest-path Cargo.toml --all-targets -- -D warnings
cargo run --offline --manifest-path Cargo.toml -- fixtures/burst.json
```

The CLI accepts a file path or stdin and writes one stable JSON object. The report includes the configured drain cadence and throughput, peak producer rate, and predicted losses attributed to each producer segment. Its sensitivity section ranks doubling ring capacity and halving drain interval by predicted reduction in lost samples. The burst fixture produces five samples in a quarter second into a three-sample ring, predicting exactly two lost samples. Replaying it produces byte-identical output.
