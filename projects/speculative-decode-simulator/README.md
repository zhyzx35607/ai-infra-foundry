# Speculative Decode Simulator

A deterministic virtual-time model comparing ordinary autoregressive decoding with draft-and-verify generation. It models sequential draft cost, one verifier pass over each draft plus the lookahead position, accepted prefixes, and one-token rejection recovery. Batch size reduces verifier cost by a square-root factor, a deliberately simple hardware scaling assumption. Compute and memory costs are additive microseconds per token; tune them to represent the target hardware.

Run `cargo run --locked -- --input scenario.json` for a versioned JSON result, or `cargo run --locked -- --input scenario.json --sweep-acceptance 0,0.5,0.8,1` for an acceptance sweep. An empty input uses documented defaults. `acceptance_distribution` optionally provides a per-position probability of acceptance; entries are independent Bernoulli draws, and verification stops at the first rejection. A rejected draft emits its accepted prefix and one recovery token. Seeded output is reproducible.

`speedup` compares total baseline latency with the maximum speculative request latency under this synchronous workload. At zero acceptance, speculative drafting and recovery add work, so no speedup is reported. This is a comparative simulator, not a predictor of a specific accelerator without calibrated cost parameters.
