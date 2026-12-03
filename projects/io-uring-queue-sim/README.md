# io_uring Queue and Completion Simulator

A deterministic, seeded, discrete-event simulator for reasoning about queue pressure without kernel access. It models a bounded outstanding submission window, latency-driven completion production, a bounded completion queue, periodic batched polling, and CQ overflow backpressure. When the CQ is full, a ready completion moves to a bounded overflow FIFO and retains its submission slot until a CQ slot opens. The CQ and outstanding submission window are each bounded by `queue_depth`.

Build and verify with:

```sh
cargo test --manifest-path projects/io-uring-queue-sim/Cargo.toml
cargo clippy --manifest-path projects/io-uring-queue-sim/Cargo.toml --all-targets -- -D warnings
```

The CLI reads one JSON object per stdin line, skips blank lines, and writes one JSON result per non-empty input line. Errors include the input line number on stderr and exit nonzero; empty stdin produces no output. A scenario has `version` (currently 1), `operations`, `seed`, `queue_depth`, `submit_batch`, `poll_batch`, `poll_interval`, workload weights (`read`, `write`, `mixed`), and three latency distributions. A latency is `{"kind":"fixed","ticks":N}` or `{"kind":"uniform","min":N,"max":M}`. Uniform samples and workload selection use a stable SplitMix64 stream. A sampled latency of zero is treated as one tick so completions cannot occur before submission.

`submit_batch` is the maximum number of operation attempts per simulated tick. A blocked submission is counted only when an operation remains to be submitted but the outstanding window is full. Due events are processed before polling at the same tick; polling then drains up to `poll_batch` completions, and any overflow entries move into newly available CQ slots. This ordering makes same-tick overflow behavior repeatable. Mean occupancies are time-weighted across elapsed ticks. Latency percentiles use nearest-rank ordering, and throughput is completed operations divided by elapsed ticks.

A sweep wraps a `base` scenario and an ordered, non-empty `queue_depths` list. Every row reuses the same seed and echoes its queue depth and batching configuration. The output includes all result rows and comparisons against the first depth in the list (`throughput_delta_ops_per_tick`, `throughput_ratio`, `p95_latency_delta_ticks`, `blocked_submissions_delta`, and `overflow_events_delta`). Duplicate depths are preserved.

Run the checked-in fixed-seed capacity sweep with:

```sh
cargo run --manifest-path projects/io-uring-queue-sim/Cargo.toml --release < projects/io-uring-queue-sim/sweep.jsonl
```

Metrics include throughput, maximum and time-weighted mean submission/CQ occupancy, maximum overflow occupancy, blocked submissions, CQ overflow events, completion latency percentiles, and completion batch size.
