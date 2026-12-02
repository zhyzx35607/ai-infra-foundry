# Continuous Batching Simulator

A deterministic discrete-event model for autoregressive inference. Each scheduling iteration has a hard token budget: prompt prefill consumes one budget unit per prompt token and each admitted sequence may emit at most one decode token in that iteration. Sequences remain active across iterations, which models continuous batching and records prefill deferrals and decode preemptions.

Policies are `fifo` (arrival then request ID) and `fair` (deadline-aware ordering with arrival and ID tie breakers). Service costs default to 0.05 ms per prefill token and 1 ms per decode token; the iteration clock advances by one millisecond, while token costs model budget consumption. Optional absolute deadlines are checked at completion.

```sh
cargo run --offline --manifest-path projects/continuous-batching-simulator/Cargo.toml -- generate --seed 7 --count 30 --output /tmp/workload.jsonl
cargo run --offline --manifest-path projects/continuous-batching-simulator/Cargo.toml -- compare --input /tmp/workload.jsonl --token-budget 64
```

`compare` accepts JSON Lines requests and emits JSON summaries with per-request traces, including queue wait, TTFT, inter-token gaps, completion latency, token budget deferrals, preemptions, and deadline misses.
