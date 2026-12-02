# CPU quota throttling simulator

This dependency-free Rust program replays deterministic CPU-bound tasks against periodic cgroup-style runtime budgets. Time values are integer microseconds. The simulator is single-CPU and non-preemptive between discrete task, arrival, and period-boundary events. FIFO and shortest-remaining-job scheduling are available. Burst credit is a bounded bank replenished by unused quota at each period boundary.

## Run

```sh
cargo run --manifest-path projects/cpu-quota-throttling-sim/Cargo.toml --offline -- \
  --quotas 25000,50000,100000 --period 100000 --burst 5000 \
  --horizon 1000000 --tasks 100 --seed 42 --policy fifo
```

The CLI writes one stable JSON object. `available_runtime_us` is the sum of quota made available at period starts, capped at the simulated horizon. `consumed_runtime_us` includes CPU time spent using quota and burst. `throttled_us` counts intervals when runnable work had neither quota nor burst available. Utilization is consumed runtime divided by available runtime, in thousandths of a percent. Queue delay is time from arrival to first execution, averaged over completed tasks. Latency percentiles use nearest-rank over completed arrival-to-finish durations. Incomplete tasks are excluded from latency statistics and reported separately.

Seeded arrivals and CPU demands are generated with a fixed SplitMix64 sequence. Reusing a seed and the same CLI arguments produces identical output.

## Verify

```sh
cargo test --manifest-path projects/cpu-quota-throttling-sim/Cargo.toml --offline
cargo clippy --manifest-path projects/cpu-quota-throttling-sim/Cargo.toml --offline --all-targets -- -D warnings
```
