# Streaming Pipeline Backpressure Planner

Deterministic integer-tick simulator and bounded-buffer sizing tool for linear streaming pipelines. Inputs are JSON. Each stage has a per-tick service rate and a FIFO capacity; a tick processes stages downstream-first, then admits source arrivals. A message advances at most one stage per tick. Overflow policy is `block` (source arrivals that cannot enter are backpressured) or `drop_newest` (counted loss).

```sh
cargo run --offline --manifest-path projects/streaming-backpressure-planner/Cargo.toml -- simulate pipeline.json
cargo run --offline --manifest-path projects/streaming-backpressure-planner/Cargo.toml -- size pipeline.json 10 4096 --no-loss
```

Input fields are `duration`, `message_bytes`, `arrival`, `stages`, and optional `policy`. Arrival kinds are `steady` (`per_tick`), `bursts` (`baseline_per_tick` plus `{start,duration,per_tick}` additions), and `seeded` (`baseline_per_tick`, `burst_probability_ppm`, `burst_min`, `burst_max`, `seed`). The simulation summary includes per-stage accepted/completed counts, peak/final occupancy, blocking, throughput, memory, bottleneck evidence, and a conservation check. The sizing command estimates capacities for a burst window and reports when the search limit cannot meet the estimate.
