# Grouped LoRA executor

This crate is a single-worker CPU reference for serving a batch whose rows choose
different LoRA adapters or weighted mixtures. It is intended to make mixed-adapter
execution and its memory demand measurable without requiring compatibility auditing,
quantized weights, or a dense adapter delta.

All tensors are validated row-major FP32 views. The input has shape `batch × input`,
the base weights `input × output`, and each adapter has `A: input × rank` and
`B: rank × output`. Adapter ranks may differ. Selection rows contain distinct adapter
indices with finite, unnormalized weights; an empty row uses only the base projection.
Base and factor elements, adapter scales, and selection weights must be finite. Any
non-finite intermediate or result is rejected.

`execute_into` computes the base projection first. It then builds a stable grouping
ordered by adapter index and original row, computes each selected row's `xA` rank
projection, and accumulates the scaled `xAB` contribution into that row's output.
Accumulation order is deterministic. Reusable `Scratch` owns the sorted selection
records and one rank vector sized to the largest adapter rank. It never owns or
constructs an `input × output` adapter delta. `low_rank_scratch_bound` provides a
conservative bound including selection records, a full batch rank tile, and metadata;
the executor uses less rank storage by reusing one vector at a time. The caller owns
the output buffer, which is not counted as scratch.

`dense_oracle` is a small-shape correctness reference. It explicitly forms one dense
`input × output` delta at a time, reuses that buffer for each row, and rejects the call
if its exact delta allocation exceeds the supplied scratch budget. Its reported
`scratch_bytes` excludes the returned output vector.

Run the deterministic correctness verifier and shape sweep from this directory:

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo run --release -- verify-bench --seed 177 --cases 200 --relative-tolerance 0.0001
cargo run --release -- bench --seed 177 --iterations 10
```

The verifier compares randomized cases against the dense oracle, checks a hand-built
scatter-order example and dimension rejection, and ensures measured scratch remains
within the declared low-rank bound. The benchmark sweeps batch size, rank, adapter
cardinality, and mixture width. Its rows report numerical error, rows per second,
grouping time as a share of total timed execution, and peak scratch bytes. Results
describe the selected shapes and host; they do not imply a universal speedup.
