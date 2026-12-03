# CPU quota throttling simulator

This dependency-free Rust program replays deterministic CPU-bound tasks against periodic cgroup-style runtime budgets. Time values are integer microseconds. The simulator models one CPU: quota above the period length is capped at one full CPU, and a runnable task runs until it completes or the next arrival, period boundary, budget exhaustion, or horizon. FIFO and preemptive shortest-remaining-time scheduling are available. The burst bank starts empty and carries unused quota across period boundaries up to the configured cap.

## Run

```sh
cargo run --manifest-path projects/cpu-quota-throttling-sim/Cargo.toml --offline -- \
  --quotas 25000,50000,100000 --period 100000 --burst 5000 \
  --horizon 1000000 --tasks 100 --seed 42 --policy fifo
```

The CLI writes one stable JSON object with the scenario inputs and results in the requested quota order. `available_runtime_us` is the sum of per-period quota grants, clipped to the horizon and one CPU's capacity. Burst only recycles unused quota, so it is not counted a second time. `quota_runtime_consumed_us` and `burst_runtime_consumed_us` split `consumed_runtime_us`; `burst_credits_added_us` reports unused quota transferred into the bank, and `burst_bank_remaining_us` is the bank left at the horizon. `throttled_us` counts intervals when runnable work had neither quota nor burst available; idle time is excluded. Utilization is consumed runtime divided by quota grants, in thousandths of a percent (`100000` means 100%). Queue delay is time from arrival to first execution, averaged over completed tasks. Latency percentiles use nearest-rank over completed arrival-to-finish durations. Incomplete tasks are excluded from latency statistics and reported separately.

Seeded arrivals and CPU demands are generated with a fixed SplitMix64 sequence. Reusing a seed and the same CLI arguments produces identical output.

## Verify

```sh
cargo test --manifest-path projects/cpu-quota-throttling-sim/Cargo.toml --offline
cargo clippy --manifest-path projects/cpu-quota-throttling-sim/Cargo.toml --offline --all-targets -- -D warnings
```
