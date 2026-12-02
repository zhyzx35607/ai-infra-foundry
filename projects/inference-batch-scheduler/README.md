# Deadline-Aware Inference Batch Scheduler

A deterministic virtual-time scheduler for heterogeneous inference requests. Policies include FIFO, shortest estimated service work, and earliest-deadline-first with estimated-work tie breaking. Requests are batched subject to batch size, queued-plus-running depth, aggregate token capacity, and memory-derived token capacity. Batch service time is the slowest request estimate in that batch, modeling parallel execution. This is a policy comparison model and requires calibrated per-token costs to predict a particular device.

Input JSON supplies `seed`, a `device` object, and `requests`. Each request has a unique `id`, `arrival_us`, `input_tokens`, `output_tokens`, and absolute `deadline_us`, with optional `cancel_us`. The device requires positive `max_batch_size`, `queue_depth`, token and memory limits, `bytes_per_token`, and prefill/decode microseconds per token.

Run `cargo run --manifest-path projects/inference-batch-scheduler/Cargo.toml -- --input projects/inference-batch-scheduler/fixtures/mixed.json`. The CLI prints one JSON object per selected policy. Set `--input -` to read JSON from stdin and `--policies fifo,deadline_aware` to select policies. Summaries report reconciled request counts, dispatched/completed throughput, p50/p95 completed latency, deadline misses, and padded-token overhead.

Replay deterministically with `cargo run --quiet --manifest-path projects/inference-batch-scheduler/Cargo.toml -- --input projects/inference-batch-scheduler/fixtures/mixed.json` and compare output bytes. The seed is carried through the summary so generated fixtures can be audited even though this simulator consumes explicit arrivals.
