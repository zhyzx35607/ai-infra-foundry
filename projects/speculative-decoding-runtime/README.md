# Speculative Decoding Acceptance Runtime

This project implements a model-independent speculative decoding step in Rust
and Python. It accepts draft proposals and verifier log-probability vectors,
then applies rejection sampling to emit a target-distribution-preserving token
prefix. The command-line interface reads one JSON object per line from standard
input and writes one result per line to standard output.

## Input protocol

Each JSONL record has the following shape:

```json
{
  "vocab_size": 3,
  "eos_token": 2,
  "seed": 42,
  "draft": [
    {"token": 0, "log_probs": [-0.6931471805599453, -0.916290731874155, -2.302585092994046]}
  ],
  "verifier": [[-0.916290731874155, -0.6931471805599453, -2.302585092994046]]
}
```

Vocabulary IDs are integers in `[0, vocab_size)`. Vocabulary size is bounded
to 65,536 and a draft block contains 1 to 256 proposals. `eos_token` must be a
valid vocabulary ID and may occur only as the last draft proposal. Draft and
verifier vectors each contain one log probability per vocabulary item. JSON
`null` denotes negative infinity and therefore zero probability. Other values
must be finite and no greater than zero. Each vector must normalize to one in
log space within `1e-3`; implementations renormalize within that tolerance to
remove floating-point drift. A draft proposal must have positive probability
under its draft distribution.

There must be one verifier distribution per proposal. An optional extra
verifier distribution enables a bonus target token when the entire draft block
is accepted. The seed is an unsigned 64-bit integer. Each input line, including
its line ending, is limited to 16 MiB by the JSONL CLI.

The runtime visits proposals from left to right. At position `i`, it accepts
draft token `x` with probability `min(1, p_i(x) / q_i(x))`. On rejection it
samples from the normalized residual `max(p_i - q_i, 0)` and ends the block.
When every proposal is accepted, the optional bonus token is sampled from the
extra verifier distribution. An accepted EOS or sampled EOS ends the output.
All calculations use log-space normalization and residual weights to handle
zero probabilities and avoid unnecessary underflow.

The seeded generator is xorshift64* with a 53-bit uniform conversion. Seed zero
uses the fixed nonzero initialization constant `0x9e3779b97f4a7c15`. This makes
replays deterministic within and across the Rust and Python implementations.
The generator consumes one value for every visited acceptance decision,
including a decision whose acceptance probability is one, then one additional
value if a fallback or bonus token must be sampled.

## Result protocol

Each input record produces a result with `tokens`, `accepted_length`,
`rejection_position`, `fallback_used`, `bonus_token`, `stopped_on_eos`,
`acceptance_probability_mean`, `draft_entropy_mean`, `verifier_entropy_mean`,
`residual_mass`, and `seed`. Rejection positions are zero-based and null when
there was no rejection. `accepted_length` counts accepted draft proposals,
excluding a fallback or bonus token. Entropy is measured in nats over the
proposal positions actually visited. `residual_mass` is zero without a
rejection and reports the pre-normalization residual mass at rejection.

Malformed and over-limit records fail with a bounded error message and a
nonzero CLI exit status. The Rust API exposes typed validation errors.

## Adaptive controller

The Rust and Python libraries include a bounded draft-length controller. It
tracks acceptance and latency estimates with an exponentially weighted moving
average. It reduces the block length when measured latency exceeds the target
budget or recent acceptance is low, and increases it when latency is safely
below budget and acceptance is high. Configuration supplies minimum and
maximum lengths, initial length, target latency, and safety margin. Updates
accept observed accepted and proposed counts plus measured latency. The first
observation initializes both estimates. Later observations use `0.8 * old +
0.2 * new`. Acceptance below `0.25` or latency above
`target * (1 + safety_margin)` reduces the current length to
`max(minimum, floor(current * 0.8))`. Acceptance at least `0.75` and latency
below `target * (1 - safety_margin)` increases it to
`min(maximum, max(current + 1, ceil(current * 1.2)))`. Other observations
leave it unchanged. The safety margin is in `[0, 1)`.

## Verification

Run the Rust checks from this directory:

```sh
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
```

Run the Python reference and CLI checks with:

```sh
python3 -m unittest discover -s tests -v
```

Run the JSONL CLI with standard input or an input file:

```sh
python3 -m speculative_decoding_runtime.cli < blocks.jsonl
python3 -m speculative_decoding_runtime.cli --input blocks.jsonl
```
