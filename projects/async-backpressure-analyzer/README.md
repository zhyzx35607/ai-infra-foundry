# Async Pipeline Backpressure Analyzer

Simulates seeded arrivals through bounded asynchronous stages with constant, uniform, or exponential service distributions. Workloads are JSON; output is stable JSON with throughput, completed-request latency percentiles, per-stage queue depth, drops, blocked time, utilization, bottleneck, and instability.

```sh
cargo run --offline --manifest-path projects/async-backpressure-analyzer/Cargo.toml -- simulate workload.json
cargo run --offline --manifest-path projects/async-backpressure-analyzer/Cargo.toml -- sweep workload.json --capacities 1,4,16 --concurrency 1,2
cargo test --manifest-path projects/async-backpressure-analyzer/Cargo.toml --offline
cargo clippy --manifest-path projects/async-backpressure-analyzer/Cargo.toml --all-targets --offline -- -D warnings
```

Example workload:

```json
{"seed":42,"duration":100,"arrivals":{"kind":"periodic","interval":0.5},"stages":[{"name":"decode","concurrency":1,"capacity":8,"policy":"block","service":{"kind":"constant","time":0.2}},{"name":"infer","concurrency":1,"capacity":2,"policy":"drop_newest","service":{"kind":"uniform","min":0.2,"max":0.8}}]}
```
