# Continuous-batching queue simulator

A deterministic discrete-event approximation of inference serving. Requests carry arrival time, prompt and output lengths, and an absolute deadline. Policies cap each scheduling step's aggregate token budget, prefill budget, active request count, and prefill chunk size. Prefill and decode token costs advance simulated time. The scheduler admits requests in arrival/id order and rotates service through active requests.

Run the built-in comparison with `cargo run --manifest-path projects/continuous-batching-queue-sim/Cargo.toml`. Provide `--input path.json` for a workload JSON document, or a sweep object with `base` and `step_token_budgets`. Results are one JSON object with queue-delay percentiles, throughput, utilization, deadline misses, starvation, and accounting totals. `generated_workload(seed, count)` provides reproducible workloads.
