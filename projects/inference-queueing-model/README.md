# Inference Queueing Model

A seeded, deterministic discrete-event simulator for inference request queues. It generates steady Poisson or piecewise-rate burst arrivals, supports fixed, uniform, and exponential service times, a configurable worker count and optional admission limit, and reports latency percentiles, queue depth, worker utilization, rejection, deadline misses, and model assumptions.

## Run

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo run -- --config config.example.json --workers 1-8
```

Input is a single scenario object or an array of scenarios. `--workers START-END` produces a stable JSON report for each scenario and worker count. The seed controls both arrival and service samples; the simulator uses a fixed PRNG and stable event tie-breaking.

## Model details

Arrival rates are requests per second; all time-valued inputs and reported latencies are milliseconds. Burst arrivals are a piecewise-constant non-homogeneous Poisson process: an exponential hazard is carried across exact rate boundaries. Requests enter one FCFS queue; the admission limit counts running and waiting requests. Same-time completions are processed before arrivals, and ties within each event kind are ordered by request ID. Service samples are independent and assigned per request. Utilization and mean queue depth are time-weighted from time zero through the final completion.

The model does not include batching, priorities, cancellations, retries, correlated trace arrivals, time-varying worker counts, or confidence intervals. Percentiles describe only the finite seeded run. A piecewise Poisson process still approximates real burst shapes, and finite-sample percentiles are not analytical guarantees. These assumptions and limitations are also included in every report.
