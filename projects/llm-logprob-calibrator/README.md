# Token log-probability calibration evaluator

An offline Rust evaluator for per-token confidence traces. It reports binary
negative log-likelihood, Brier score, fixed-width and adaptive expected
calibration error, perplexity, reliability tables, and selective coverage-risk
curves. It fits deterministic binary temperature scaling and monotone isotonic
maps using sequence-disjoint training and held-out evaluation.

## Trace format

Input is JSON Lines, one bounded trace record per line:

```json
{"schema_version":1,"sequence_id":"req-17","task":"summarization","metadata":{"model":"example"},"tokens":[{"token_index":0,"probability":0.91,"correct":true,"mask":true},{"token_index":1,"probability":0.63,"correct":false}]}
```

`probability` is the model's confidence that its token prediction is correct,
and `correct` is the observed binary outcome. Thus NLL is binary log loss
`-y ln(p) -(1-y) ln(1-p)` and Brier is `(p-y)^2`. This definition supports
calibration of token decisions from serving traces; it is distinct from
sequence-level generative perplexity computed from the probability of the gold
token. Masked records are validated but excluded from all metrics. Token indices
must be strictly increasing within each trace record. Unknown fields and values
outside the bounded schema are rejected.

Each line is limited to 64 MiB and 500,000 tokens. Sequence IDs are kept intact
for sequence-level report slices; repeated sequence IDs stay in one split and
are combined in their sequence slice. Task and metadata are retained with each token.

## Run

```sh
cargo run --release --manifest-path projects/llm-logprob-calibrator/Cargo.toml -- \
  --input traces.jsonl --holdout-fraction 0.2 --max-selective-risk 0.1
```

The default output is a stable JSON report. Use `--format table` for a compact
human-readable calibration table. `--output report.json` writes to a file;
otherwise output goes to stdout. The split hashes sequence IDs deterministically,
so all records for one sequence stay in the same partition and repeated runs
produce the same report.

The report includes baseline, temperature-scaled, and isotonic held-out metrics,
by-task and by-sequence comparisons, calibration maps and monotonicity results,
reliability and coverage-risk points, and a confidence threshold recommendation
for the requested maximum selective risk. Training metrics are deliberately not
mixed into held-out evaluation.

## Validation

```sh
cargo test --manifest-path projects/llm-logprob-calibrator/Cargo.toml
cargo clippy --manifest-path projects/llm-logprob-calibrator/Cargo.toml --all-targets -- -D warnings
```
