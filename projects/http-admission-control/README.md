# HTTP admission control

This crate provides a Tokio admission controller with a bounded FIFO queue, per-waiter deadlines, cancellation-safe queue registration, and RAII permits. Its AIMD controller uses a rolling window of observed backend latency and timeout signals. At each configured update interval it halves the limit when at least one quarter of samples exceed the latency target or time out, and increases it by one when all samples meet the target.

Run the deterministic fixed-versus-adaptive load scenario with:

```sh
cargo run --locked --bin loadgen
```

The scenario steps backend latency after 20 ms, asserts the in-flight ceiling and checks that expired waiters are never admitted. It compares timeout counts between fixed and adaptive limits.

Run the local HTTP example with:

```sh
cargo run --locked --bin proxy
```

`GET /work` simulates a backend request. `GET /metrics` returns admission, queue, rejection, expiration, in-flight, and observed-latency counters. Set `LISTEN_ADDR` to change the bind address and `BACKEND_DELAY_MS` to change simulated backend latency.

Run the test and lint suites with:

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```
