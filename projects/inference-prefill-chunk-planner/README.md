# Inference prefill chunk planner

This crate is a deterministic, server-independent discrete-event model for prompt prefill sharing one normalized accelerator with autoregressive decode. It compares uninterrupted prefill with fixed-size chunking and decode-priority or round-robin scheduling. It does not model a particular GPU, kernel, batching implementation, or inference server.

## Model and assumptions

The accelerator has a single work-conserving service lane. `work_per_second` sets its service rate in abstract work units; prefill and decode token costs convert token counts into those units. A prefill token costs `prefill_work_per_token`, and each emitted decode token costs `decode_work_per_token`. Every scheduler dispatch adds the configured `scheduler_overhead_seconds`. Chunk size is measured in prompt tokens; a final chunk may be shorter. Requests have a fixed arrival time, prompt length, and output length. Each request must complete prefill before its first decode token can be emitted.

The model uses deterministic arrivals and fixed token costs. It excludes batch-size-dependent throughput, KV-cache capacity, memory bandwidth, kernel launch variance, speculative decoding, and host/runtime overhead beyond the explicit dispatch cost. Treat absolute values as scenario estimates; the useful comparison is how policies trade prefill completion against decode delay under the same assumptions.

Metrics include request TTFT and decode inter-token delays, aggregate tail values, decode interruption relative to the modeled baseline ITL, prefill queueing and makespan, scheduler overhead, and accelerator occupancy/utilization. TTFT runs from request arrival to completion of its first decode token; ITL runs between decode token completions; interruption is `max(0, maximum ITL - baseline ITL)`. Percentiles use nearest rank, `ceil(p * n)`. The CLI emits these semantics, scenario assumptions, and ranking criteria in leading CSV comment lines.

## Run

From this directory:

```sh
cargo run --offline -- sweep --input fixtures/controlled.conf
cargo test --offline
cargo fmt --all -- --check
cargo clippy --offline --all-targets -- -D warnings
```

The sweep is deterministic and ranks configurations by maximum decode interruption, p95 decode inter-token delay, p95 TTFT, and prefill duration, in that order. It emits chunk-size/policy comparisons, including the unchunked baseline. `--input` reads a small `key=value` fixture; command-line options can override its values. Pass `--help` for the supported fields and options.

## Controlled interruption fixture

`fixtures/controlled.conf` starts an interactive request first so decode is active, then submits a 4,096-token prefill that emits one output token. The capacity assumptions make that prompt take about four seconds before scheduling overhead, and both requests have a real first output token for TTFT measurement. The sweep compares unchunked prefill with chunked policies; chunks bound the interval for which a prefill dispatch can hold the lane, while the per-dispatch cost is reported as the resulting prefill overhead. Smaller chunks reduce decode disruption and add more scheduling overhead, making the trade-off measurable rather than assuming chunking is free.
