# Inference Queue Simulator

A deterministic discrete-event simulator for online inference admission and continuous batching. It models request arrival, prompt prefill, per-request decode, deadlines, and cancellation without a model runtime or GPU.

## Run

```sh
cargo run --manifest-path projects/inference-queue/Cargo.toml -- generate --seed 42 --count 1000 --output /tmp/workload.jsonl
cargo run --manifest-path projects/inference-queue/Cargo.toml -- sweep --input /tmp/workload.jsonl --max-batch 8
```

`generate` writes seeded JSONL with arrival time, prompt/decode tokens, deadline, and optional cancellation. `sweep` emits JSON summaries for FIFO, shortest-predicted-work, and earliest-deadline-first batch admission. `--input -` and `--output -` use standard streams. Prompt cost is the longest prompt in a batch; decode service cost is modeled per request. Queue wait, TTFT, completion latency, deadline misses, completed throughput, and maximum admission starvation are reported.

Run tests and lint with:

```sh
cargo test --manifest-path projects/inference-queue/Cargo.toml
cargo clippy --manifest-path projects/inference-queue/Cargo.toml --all-targets -- -D warnings
```
