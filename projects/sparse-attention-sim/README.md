# Sparse Attention Simulator

Deterministic analytical estimates for block-sparse attention layouts. The simulator does not execute kernels. FLOPs count multiply-add as two operations. A layout stores sorted unique `(row, column)` block coordinates over a square ceiling-divided sequence grid.

Each JSONL input line contains a workload, active block coordinates, candidate tile sizes, and model weights. One JSON response is emitted per input line. Invalid candidates appear under `rejected` with their reason while valid candidates are ranked by weighted modeled latency and temporary bytes. Invalid JSON or request-level errors are emitted as an `error` object with the input line number.

Run with `cargo run --manifest-path projects/sparse-attention-sim/Cargo.toml < projects/sparse-attention-sim/fixtures/basic.jsonl`. Fields are strict and unknown keys are rejected. Sequence dimensions are bounded to one million, head dimension to 16,384, and candidate lists to 256 entries.

Memory accounting reads padded Q/K and V tensors once, accounts for one score intermediate per active padded block, and includes the output tensor in temporary storage. The latency estimate adds launch cost, executed arithmetic time, and modeled memory time without overlap. These explicit simplifying assumptions make comparisons repeatable, not hardware predictions.
