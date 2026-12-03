# Deadline-Aware Inference Batch Scheduler

A deterministic virtual-time scheduler for heterogeneous inference requests. Policies include FIFO, shortest estimated service work, and earliest-deadline-first with estimated-work tie breaking. Requests are batched subject to batch size, queued-plus-running depth, aggregate token capacity, and memory-derived token capacity. Batch service time is the slowest request estimate in that batch, modeling parallel execution. This is a policy comparison model and requires calibrated per-token costs to predict a particular device.

Input JSON supplies `seed`, a `device` object, and `requests`. Each request has a unique `id`, `arrival_us`, `input_tokens`, `output_tokens`, and absolute `deadline_us`, with optional `cancel_us`. The device requires positive `max_batch_size`, `queue_depth`, token and memory limits, `bytes_per_token`, and prefill/decode microseconds per token.

Run `cargo run --manifest-path projects/inference-batch-scheduler/Cargo.toml -- --input projects/inference-batch-scheduler/fixtures/mixed.json`. The CLI prints one JSON object per selected policy. Set `--input -` to read JSON from stdin and `--policies fifo,deadline_aware` to select policies. Summaries report reconciled request counts, dispatched/completed throughput, p50/p95 completed latency, deadline misses, and padded-token overhead.

Replay deterministically with `cargo run --quiet --manifest-path projects/inference-batch-scheduler/Cargo.toml -- --input projects/inference-batch-scheduler/fixtures/mixed.json` and compare output bytes. The seed is carried through the summary so generated fixtures can be audited even though this simulator consumes explicit arrivals.

## Generated workload comparison

The crate also provides a generated-workload engine with FIFO, fixed-window, earliest-deadline, and priority-aware batching. It models per-request prompt/decode limits, total batch tokens as a conservative KV reservation, sequence capacity, queue bounds, TTFT, queue delay, deadline misses, and completion-tail latency. A seeded exponential-arrival workload is generated once and replayed unchanged under all four policies.

Run the comparison mode with a config containing `workload`, `hardware`, `max_queue_size`, and `batch_window_ms`:

```sh
cargo run --manifest-path projects/inference-batch-scheduler/Cargo.toml -- --config comparison.json
```

The comparison output is a deterministic JSON array with request-level queue/completion outcomes, deadline misses, latency percentiles, throughput, and sequence/token utilization. The existing `--input` JSONL replay interface remains available for explicit request traces and cancellation scenarios.

Export the seeded request trace as JSON with `--generate` and the same config. Comparison reports also embed the generated trace so policy metrics can be audited against identical offered work.

Example generated-comparison config:

```json
{
  "workload": {
    "requests": 1000,
    "arrival_rate_per_sec": 120.0,
    "seed": 42,
    "max_prompt_tokens": 512,
    "max_decode_tokens": 128,
    "deadline_ms": 250.0,
    "priority_levels": 4
  },
  "hardware": {
    "max_sequences": 16,
    "max_batch_tokens": 8192,
    "max_prompt_tokens": 4096,
    "max_decode_tokens": 2048,
    "prefill_tokens_per_ms": 500.0,
    "decode_tokens_per_ms": 80.0,
    "batch_overhead_ms": 1.0
  },
  "max_queue_size": 256,
  "batch_window_ms": 3.0
}
```
