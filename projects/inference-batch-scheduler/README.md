# Inference batch scheduler

A deterministic discrete-event simulator for deadline-aware batching. Requests share a batch only when their model, complete tensor shape, and execution constraints match. The scheduler flushes at the earliest configured wait/deadline boundary, caps batch size, and gives aged queue groups dispatch priority to prevent starvation.

## JSONL

Each line is a request event:

```json
{"type":"request","request":{"id":"r1","arrival":0,"deadline":20,"key":{"model":"encoder","shape":{"dimensions":[1,128,128]},"constraints":{"precision":"fp16","adapter":null,"device":"gpu0"}}}}
```

Generate replayable arrivals and compare immediate dispatch with batching:

```sh
cargo run --release -- generate --seed 42 --count 100 > workload.jsonl
cargo run --release -- replay --input workload.jsonl --max-wait 3 --max-batch-size 8
```

`replay` emits one JSON record per policy with mean and maximum queue delay, batch utilization, deadline misses, elapsed time, and request throughput. Omit `--input` to generate arrivals from `--seed`, `--count`, and `--arrival-span`.

## Checks

Run `cargo test`, `cargo fmt --check`, and `cargo clippy --all-targets -- -D warnings` from this directory.
