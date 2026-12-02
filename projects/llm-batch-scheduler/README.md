# LLM Continuous-Batching Admission and Preemption Simulator

This crate simulates deterministic continuous-batching admission for LLM inference requests. Each request has an arrival time, deadline, prompt and output token counts, priority, model, and optional adapter. The service profile limits batch tokens, concurrent sequences, per-request tokens, and KV-cache tokens while defining prefill and decode rates.

The simulator preserves generated-token progress across preemption. FIFO, shortest-remaining-work, and deadline-aware policies select queued requests, with priority as a tie-breaker for deadline-aware scheduling. Admission waits for both a sequence slot and prompt KV capacity. Running requests retain their prompt and generated tokens in KV, and capacity is checked again as output grows. Metrics report completion, queue delay, deadline misses, preemptions, throughput, and token and KV utilization.

The workload generator uses a fixed integer PRNG, so a seed produces byte-stable JSON metrics. Run the focused test suite and strict Clippy checks with:

```sh
cargo test --manifest-path projects/llm-batch-scheduler/Cargo.toml --offline
cargo clippy --manifest-path projects/llm-batch-scheduler/Cargo.toml --all-targets --offline -- -D warnings
cargo run --quiet --manifest-path projects/llm-batch-scheduler/Cargo.toml -- benchmark --seed 7 --requests 1000 --policy deadline_aware
```

The CLI accepts `fifo`, `shortest_remaining_work`, and `deadline_aware` policies. Results are emitted as one JSON object, including per-request completion and queue-delay details.
