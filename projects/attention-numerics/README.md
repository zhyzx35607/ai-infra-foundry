# Attention Numerics

A bounded CPU analyzer for synthetic scaled dot-product attention workloads. It compares a stable max-subtracted FP64 softmax reference with a candidate that rounds inputs, products, and accumulation through FP32, IEEE half, or bfloat16 arithmetic. Candidate tile size controls partial reduction grouping; `unstable_softmax` deliberately omits max subtraction and is useful for exercising tolerance diagnostics.

Run the generated deterministic workload (exit status 1 means a tolerance failure was detected):

```sh
cargo run --manifest-path projects/attention-numerics/Cargo.toml --locked -- --synthetic
cargo run --manifest-path projects/attention-numerics/Cargo.toml --locked -- --input projects/attention-numerics/examples/deterministic-workload.json --output report.json
```

Input is a JSON `Workload` with `cases` (1–128 entries), each containing `sequence` (1–512), `head_dim` (1–128), `heads`/`batch` (1–16), `mask` (`none`, `causal`, or `window`), `window` (1–512), and `seed` (u64). Candidate fields are `format` and `accumulation` (`f32`, `f16`, `bf16`), `tile` (1–512), and `unstable_softmax`. The report is JSON schema version 1 and includes per-case max/mean absolute error, max relative error, RMS error, failing element count, and tolerance diagnostics. Relative and absolute tolerance violations are reported when both thresholds are exceeded for an element.
