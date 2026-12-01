# Inference Batcher

A deterministic discrete-event simulator for request batching. Trace input is JSON Lines with one object per request:

```json
{"id":"req-1","arrival":0,"sequence_length":128,"deadline":20}
```

Arrival and deadline use integer simulation ticks. Deadlines are absolute completion deadlines. A request is counted as a miss when its batch completion time is later than its deadline. Sequence length is the token work used for capacity and service calculations.

Run a trace with `cargo run --manifest-path projects/inference-batcher/Cargo.toml -- --trace trace.jsonl --policy fifo`. Select `length-bucketed` to prefer shorter requests among those waiting. `--max-tokens`, `--max-items`, `--max-wait`, and `--service-tokens-per-tick` configure batch capacity and service time.

Run the seeded workload with `cargo run --manifest-path projects/inference-batcher/Cargo.toml -- --benchmark --seed 42 --count 1000`. The JSON report includes completion throughput, end-to-end latency percentiles, queue latency, deadline misses, mean batch occupancy, and padding waste. Batch records include the exact schedule.

`max-wait` is measured from the oldest waiting request. A batch starts sooner when it reaches its item limit or the trace has no more arrivals before the wait expires. Service runs in parallel for batch members and takes the ceiling of aggregate token work divided by the configured token rate, with a minimum of one tick.
