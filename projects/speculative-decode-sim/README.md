# Speculative Decode Simulator

A deterministic, seeded simulator for comparing ordinary autoregressive decoding with draft-and-verify strategies. It models draft token latency, per-token acceptance probability, verifier fixed and per-token batch costs, and target-model correction work at rejection.

Run the built-in workload with:

```sh
cargo run --manifest-path projects/speculative-decode-sim/Cargo.toml --locked --release
```

Optional arguments are `--tokens N`, `--seed N`, and `--replicates N`. The output is JSON. Each strategy reports throughput, speedup against the analytical ordinary-decoding rate, accepted-draft-token distribution, mean accepted count, and a 95% normal confidence interval across seeded replicates. Draft lengths must fit the configured verifier batch capacity. All latencies must be finite and non-negative, target-token latency must be positive, and acceptance probabilities must be in `[0, 1]`.

The simulator treats each round as drafting the configured number of tokens and verifying them in one batch. If a rejection occurs, it counts the accepted prefix plus one target correction token. A fully accepted draft emits one additional target token. This simple model is intended for workload-level comparisons, not kernel-level performance prediction.
