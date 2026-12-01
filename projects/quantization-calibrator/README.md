# Quantization calibrator

Self-contained Rust streaming activation calibration and quantization planner. It supports bounded per-channel reservoir samples, per-tensor or per-channel planning, min/max, percentile and histogram range selection, signed/unsigned integer formats from 2 to 16 bits, explicit non-finite handling, saturation and deterministic sampled reconstruction error summaries.

The stream is channel-interleaved: element `i` belongs to channel `i % channels`. Each channel retains at most `--capacity` values. The additional fixed histogram storage is `channels * bins * 8` bytes. A fixed seed makes reservoir choices and generated activations repeatable.

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo run --locked --release -- --values 100000 --channels 8 --capacity 4096 --seed 7 --method histogram
```

The benchmark smoke command reports deterministic planning metrics and throughput plus the retained sample-memory bound:

```sh
cargo run --locked --release -- --values 1000000 --channels 16 --capacity 1024 --seed 7 --method percentile --bench
```

Sample memory must be no greater than `channels * capacity * 8` bytes; benchmark throughput is printed as values/second. `--bench` is accepted as a reporting marker; every CLI invocation emits the same metrics, including sample retention and timing-independent plan output.
