# Speculative Decode Simulator

A deterministic seeded simulator for draft-and-verify decoding. It models proposal cost, per-token acceptance, batched target verification, rejection correction, and the extra target token emitted after a fully accepted draft. It compares strategies only within speculative decoding; the ordinary target-token rate is reported as a reference.

Build and test offline with `cargo test --manifest-path projects/speculative-decode-sim/Cargo.toml --locked --offline` and run strict lint with `cargo clippy --manifest-path projects/speculative-decode-sim/Cargo.toml --locked --offline --all-targets -- -D warnings`.

`cargo run --manifest-path projects/speculative-decode-sim/Cargo.toml --locked --release -- --input projects/speculative-decode-sim/sweep.json` runs the checked-in Cartesian sweep and prints one compact JSON result per configuration. `--jsonl` reads one workload or sweep object per stdin line. A workload has `tokens`, `seed`, optional `replicates` (minimum two), `model`, and `strategies`; each strategy has `draft_length` and `acceptance_probability`. Sweep inputs have a `base` workload plus arrays `draft_lengths` and `acceptance_probabilities`.

Each strategy result reports effective tokens per second, speedup, observed accepted-prefix distribution and mean, confidence interval across replicates, target verifier and correction token counts, total proposed draft tokens, draft overhead, rounds, emitted tokens, and elapsed modeled latency. Counts are aggregated over replicates, so `simulated_tokens` equals `tokens * replicates`. Draft length must leave one verifier slot for the bonus token. All cost latencies are milliseconds; costs must be finite and non-negative, with positive target latency.
