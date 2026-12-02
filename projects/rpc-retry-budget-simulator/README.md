# RPC Retry Budget Simulator

A deterministic Rust simulator for comparing bounded retries under configurable RPC latency and failures. It emits a JSON summary or failure-probability sweep, including attempt amplification, deadline misses, queue observations, successful completion, latency percentiles, and depth attribution.

Run `cargo run --manifest-path projects/rpc-retry-budget-simulator/Cargo.toml --offline -- run`. Provide a JSON `Config` with `--config config.json`; distribution objects use `{"kind":"fixed","seconds":0.02}`, `{"kind":"uniform","min_seconds":0.01,"max_seconds":0.05}`, or `{"kind":"exponential","mean_seconds":0.03}`. Sweep with `... -- sweep --failures 0,0.1,0.3`.

`max_attempts` includes the first attempt; `retry_budget` is the maximum number of retries per request. Seeded pseudo-random samples make a run and sweep reproducible.
