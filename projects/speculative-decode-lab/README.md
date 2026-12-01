# Speculative Decode Lab

A deterministic Rust simulator for speculative draft-and-verify decoding. Conditional acceptance probabilities control a seeded sequential prefix process. Verification emits each accepted draft token and one target correction token when a proposal is rejected. Metrics include proposed and wasted draft work, accepted prefixes, correction and target tokens, verifier calls, modeled compute latency, baseline latency, and speedup.

Run the single-request fixture with `cargo run --offline -- simulate --fixture fixtures/mixed_acceptance.json`. Repeating the command with the same fixture produces identical JSON. Sweep acceptance and draft-window values with `cargo run --offline -- sweep --acceptance 0.5,0.8,0.95 --draft-lengths 2,4,8`. Use `--format json` for a JSON array instead of JSONL.

`cargo run --offline -- workload --file fixtures/seeded_workload.json --seed 42` runs the included multi-request fixture against its sequential and speculative strategies. Requests execute concurrently as independent service paths. The output reports aggregate throughput, target and draft work, verification counts, p50/p95/p99 request latency, and per-request results. Workload input is limited to 1 MiB, 10,000 requests, 100 strategies, and 1,000,000 output tokens per request.

Run the seeded comparison matrix with `cargo run --offline -- benchmark --seed 42`. It compares sequential decoding and draft windows 2, 4, 8, and 16 on a deterministic 32-request workload. Every line is a machine-readable JSON result.

Acceptance probabilities are conditional by position in the proposed prefix. Greedy and stochastic labels share the probabilistic abstraction because model-token distributions are not available. The `acceptance_probability` configuration field is metadata. The acceptance trace controls decisions.
