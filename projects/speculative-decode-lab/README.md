# Speculative Decode Lab

A deterministic simulator for draft-and-verify speculative decoding. It models sequential prefix acceptance, verifier correction tokens, draft compute, verifier batch overhead, and per-token verifier cost without model weights.

Run fixture simulation with `cargo run --locked -- simulate --fixture fixtures/mixed_acceptance.json`. Repeat a run with the same seed for byte-identical JSON output. Sweep parameters with `cargo run --locked -- sweep --acceptance 0.5,0.8,0.95 --draft-lengths 2,4,8 --format jsonl`. Use `--format json` for a JSON array. Each result includes modeled latency, target-only baseline latency, speedup, accepted prefix count, wasted proposals, verifier calls, and per-round trace.

Run benchmark smoke matrix with `cargo run --locked --release -- benchmark --seed 42`. It covers five acceptance rates and five draft lengths. `cargo test --locked` and `cargo clippy --locked --all-targets -- -D warnings` validate the crate.

Acceptance probabilities are conditional per successive token in the current draft prefix. A rejected draft prefix emits one verifier correction token. Greedy and stochastic modes currently share the configured acceptance trace because this simulator abstracts model-token distributions into acceptance probabilities. `acceptance_probability` in a config is descriptive metadata. The `acceptance` trace controls actual decisions.
