# RPC load-shedding simulator

A seeded discrete-event simulator for exploring RPC admission, bounded queues, service-time variability, and deadline misses under overload. It compares FIFO, earliest-deadline-first (EDF), and deadline-aware admission using the same generated workload. Reports include request outcomes, latency percentiles, deadline misses, rejected work, and worker utilization; optional JSONL traces preserve the event sequence for inspection.

Compare all policies on the same reproducible overload workload with:

```sh
cargo run --manifest-path projects/rpc-load-shedding-sim/Cargo.toml -- compare \\
  --seed 485 --requests 1000 --arrival-rate 2 \\
  --workers 4 --queue-capacity 8 --service-min 5 --service-max 15 --deadline-after 12
```

Use `rpc-load-shedding-sim compare --help` for options. Set an explicit seed to reproduce a workload; comparing policies with the same seed keeps arrivals, service requirements, and deadlines identical. Add `--trace events.jsonl` for the event trace and `--outcomes requests.jsonl` for per-request outcomes.

Run project checks with:

```sh
cargo test --manifest-path projects/rpc-load-shedding-sim/Cargo.toml
cargo clippy --manifest-path projects/rpc-load-shedding-sim/Cargo.toml --all-targets -- -D warnings
```
