# Async Pipeline Backpressure Analyzer

This crate simulates bounded asynchronous pipelines before deployment. Each stage has a finite queue, exponential service-time distribution, and an overload policy (`block`, `drop_newest`, or `shed`). Sources use seeded Poisson arrivals with an optional periodic high-rate burst envelope. Stage links form a directed acyclic graph; cycles and invalid rates/capacities are rejected. A hard event limit bounds simulation work.

Run the JSONL CLI with `cargo run --offline --manifest-path projects/async-backpressure-analyzer/Cargo.toml -- < scenarios.jsonl`. Each non-empty input line is a self-contained scenario and yields one deterministic JSON report. Add `--compare` to emit one object containing all reports and a bottleneck frequency map.

Example scenario:

```json
{"name":"overload","duration":30,"seed":7,"max_events":200000,"arrival":{"rate":8,"burst_rate":20,"burst_period":5,"burst_duration":1},"stages":[{"name":"decode","capacity":16,"service_rate":12,"policy":"block","next":"store"},{"name":"store","capacity":4,"service_rate":3,"policy":"drop_newest"}]}
```

Reports include per-stage offered/completed events, losses, blocked count, maximum and mean queue depth, utilization, loss rate, and the attributed bottleneck. Utilization and queue summaries cover processed event time; when `event_limit_reached` is true, the run is intentionally truncated and should be repeated with a larger cap for deployment estimates.
