# Speculative Decode Simulator

An offline Rust simulator for draft-and-verify decoding. It uses no model weights or proprietary datasets. Inputs are JSON, costs are microseconds per token, and output is a stable JSON array with schema version 1.

## Run

```sh
cargo run --locked -- --input scenario.json
cargo run --locked -- --input scenario.json --sweep-acceptance 0,0.5,0.8,1
cargo run --locked -- --input scenario.json --sweep-draft-lengths 1,3,5,8
cargo run --locked -- --input scenario.json --sweep-acceptance-distributions '[[0.95,0.8,0.5],[0.8,0.8,0.8]]'
```

With no file or stdin content, documented defaults are used. The acceptance-distribution sweep takes a JSON array of distributions. Each distribution must have one value for every configured draft position. Draft-length sweeps compare uniform policies using `acceptance_probability`.

An input can omit fields to use defaults. The fields are `seed`, `requests`, `output_tokens`, `draft_length`, `batch_size`, `acceptance_probability`, optional `acceptance_distribution`, and the six per-token costs `draft_compute_us`, `draft_memory_us`, `verifier_compute_us`, `verifier_memory_us`, `recovery_compute_us`, and `recovery_memory_us`.

Requests, output tokens, draft length, and batch size must be positive and at most 100,000, 100,000, 10,000, and 1,000,000 respectively. The request/output product is limited to 10,000,000 tokens, and worst-case proposed positions are limited to 100,000,000. Acceptance probabilities are finite values in [0,1]. A supplied distribution must have exactly `draft_length` entries. Cost components are finite and nonnegative, at most 1,000,000,000 microseconds each, and each operation's combined compute and memory cost is at least 0.000000001 microseconds.

## Simulation semantics

Each draft position has an independent Bernoulli acceptance draw. For every batch, the simulator generates up to `draft_length` proposals, draws in position order, and accepts a proposal when its draw is less than the position's probability. It stops drawing at the first rejection. Positions after that rejection were drafted but are discarded. The PRNG is xorshift64 with shifts 13, 7, and 17. Seed zero is mapped to `0x9e3779b97f4a7c15`; each draw uses the high 53 bits divided by 2^53.

One verifier call scores all proposed positions and one next-token position. An all-accepted batch emits its proposals plus that next token. A rejected batch emits the accepted prefix plus one recovery token and incurs one `recovery` operation. Output is capped at `output_tokens`; verification costs are still charged for positions computed before that cap.

Draft token costs are sequential and additive. Verifier position costs are divided by `sqrt(batch_size)`, an explicit hardware scaling assumption. Recovery cost is additive and unscaled. Baseline and speculative requests are modeled as running concurrently. Elapsed virtual time is the slowest request latency, and throughput is total generated tokens divided by that elapsed time. Latency percentiles use the nearest-rank rule, `ceil(p * request_count) - 1` in sorted order.

Metrics report generated tokens, verifier calls and positions, draft proposals, accepted draft tokens, wasted draft proposals, recovery tokens, latency p50/p95/p99, throughput, elapsed time, and speedup over the target-only baseline. `verifier_tokens` includes the one next-token position computed by every verifier call. Draft waste includes each rejected proposal and every later proposal discarded after the first rejection.
