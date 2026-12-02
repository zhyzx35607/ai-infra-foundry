# Block I/O Pressure Analyzer

A deterministic, trace-driven estimator for block-device queueing. It uses no kernel privileges and reads either a JSONL trace file or stdin, then compares it against one or more device profiles.

## Input

Each JSONL record has `arrival_ns`, positive `size_bytes`, and `op` (`read`, `write`, or `flush`). Supply either `service_ns` (observed service duration) or `completion_ns` (observed absolute completion timestamp). Empty lines are ignored. Input is capped at 64 KiB per line and one million records; requests are ordered by arrival time.

Profiles are a JSON array, for example:

```json
[{"name":"single-ssd","queues":1,"bandwidth_bytes_per_sec":500000000,"overhead_ns":20000},{"name":"four-queue","queues":4,"bandwidth_bytes_per_sec":500000000,"overhead_ns":20000}]
```

Run `cargo run --release -- trace.jsonl profiles.json`; use `-` instead of the trace path to read stdin. Each profile produces one JSON result line with IOPS, utilization, mean and p50/p95/p99 latency, maximum outstanding depth, and a coarse bottleneck attribution.

## Model assumptions

Each request is assigned to the currently earliest-free queue (work-conserving multi-queue dispatch); FIFO ordering applies within each queue. Estimated service is `size_bytes / bandwidth + overhead_ns`, unless a record supplies service duration. A completion timestamp represents observed completion and contributes its arrival-to-completion latency. The model does not infer hardware scheduling, merges, caching, or read/write asymmetry. Utilization is aggregate modeled service divided by elapsed trace span and queue count, capped at one. Empty and zero-span traces report zero rates and utilization.

## Verification

`cargo test --offline` and `cargo clippy --offline --all-targets -- -D warnings`.
