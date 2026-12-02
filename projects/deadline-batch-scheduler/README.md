# Deadline-aware inference batch scheduler

This crate simulates FIFO, earliest-deadline-first, and bounded-wait queue policies using virtual time. Requests specify arrival time, token cost, deadline, and model. Each model has a base service time and per-token service time. A dispatched batch contains requests for one model and uses the profile duration for the sum of its tokens.

Run a deterministic seeded synthetic burst comparison:

```sh
cargo run --manifest-path projects/deadline-batch-scheduler/Cargo.toml -- compare --seed 42 --count 1000 --bursts 10
```

Or compare a JSON workload from a file or standard input:

```sh
cargo run --manifest-path projects/deadline-batch-scheduler/Cargo.toml -- compare --input workload.json
cargo run --manifest-path projects/deadline-batch-scheduler/Cargo.toml -- generate --seed 42 > workload.json
```

Workload JSON contains a `requests` array and a `service_profiles` object keyed by model name. Parser limits are 16 MiB, 100,000 requests, and 256 model profiles. Reports include p50/p95/p99 completion latency, deadline misses, capacity utilization, maximum queue wait, and requests that waited at least the configured bounded-wait threshold.
