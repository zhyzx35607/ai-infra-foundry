# RPC Retry Budget Simulator

A deterministic Rust discrete-event simulator for bounded retries across a chain of RPC services. It reports successful requests, deadline misses, attempt amplification, queue observations, latency percentiles, and per-depth attribution. The CLI writes JSON to standard output for direct use by scripts.

## Run a simulation

```sh
cargo run --manifest-path projects/rpc-retry-budget-simulator/Cargo.toml --offline -- run
cargo run --manifest-path projects/rpc-retry-budget-simulator/Cargo.toml --offline -- run --config config.json
```

The config is JSON matching `Config`. For example:

```json
{
  "seed": 7,
  "requests": 1000,
  "arrival_interval_seconds": 0.01,
  "deadline_seconds": 1.0,
  "services": [
    {"latency": {"kind": "exponential", "mean_seconds": 0.025}, "failure_probability": 0.05, "capacity": 32, "fanout": 1},
    {"latency": {"kind": "fixed", "seconds": 0.04}, "failure_probability": 0.02, "capacity": 16, "fanout": 0}
  ],
  "max_attempts": 3,
  "retry_budget": 2,
  "backoff_seconds": 0.01,
  "backoff_multiplier": 2.0,
  "max_backoff_seconds": 0.2,
  "jitter": true
}
```

Latency distributions are `fixed` with `seconds`, `uniform` with `min_seconds` and `max_seconds`, or `exponential` with `mean_seconds`. `max_attempts` includes the initial attempt. `retry_budget` limits retries per request, and both limits apply.

## Sweep failure and offered load

Set every service's failure probability in turn with `sweep`:

```sh
cargo run --manifest-path projects/rpc-retry-budget-simulator/Cargo.toml --offline -- sweep --config config.json --failures 0,0.1,0.3,0.6
```

Explore arrival rates relative to the configured interval with `load-sweep`. A multiplier above 1 increases offered load by reducing the interval:

```sh
cargo run --manifest-path projects/rpc-retry-budget-simulator/Cargo.toml --offline -- load-sweep --config config.json --multipliers 0.5,1,1.5,2
```

Both sweeps emit JSON arrays. Each point reports the full metrics object, an `overload_threshold` flag, and a `retry_storm_threshold` flag. Overload is flagged when a queue forms or deadline misses exceed half of requests. A retry storm is flagged when attempts per request exceed 75% of `max_attempts`. These are simulator heuristics for comparing scenarios. Seeded samples keep repeated runs reproducible.

Run tests with:

```sh
cargo test --manifest-path projects/rpc-retry-budget-simulator/Cargo.toml --offline
```
