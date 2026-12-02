# Tensor-parallel communication planner

Reads one JSON request from stdin and emits a deterministic JSON ranking. Inputs use `model` (`hidden_size`, `attention_heads`, `sequence_length`, `batch_size`, `dtype`), `topology` (`ranks`, `link_bandwidth_bytes_per_second`, optional `link_latency_seconds`), and 1–256 `candidates` (`name`, `tensor_parallel_ranks`, `algorithm`). Dtypes are `f16`, `bf16`, `f32`, and `f64`; algorithms are `ring`, `recursive_doubling`, and `direct`.

Run with `cargo run --manifest-path projects/tensor-parallel-communication-planner/Cargo.toml --offline < request.json`. Candidate layouts are feasible when both hidden size and attention head count divide evenly by their TP degree. Infeasible layouts are retained, explicitly marked, and ranked after feasible ones. Per-operation output reports bytes sent per rank, aggregate rank-transmitted bytes, phase count, and a latency-plus-bandwidth estimate.

Ring all-reduce sends `2(P-1)N/P` bytes per rank in `2(P-1)` phases; recursive doubling sends `(P-1)N` bytes in `ceil(log2(P))` phases; direct all-reduce sends `2(P-1)N` bytes in two phases. Ring reduce-scatter/all-gather/all-to-all use `(P-1)N/P` bytes per rank and `P-1` phases; direct variants use `(P-1)N` bytes in one phase; recursive doubling uses that same byte count in `ceil(log2(P))` phases. `N` is the estimated activation elements per rank and values are multiplied by dtype width. A single rank has zero network bytes and phases.

All dimensions, candidate counts, ranks, bandwidth, and latency are validated before planning. Byte calculations saturate at `u64::MAX`; estimated seconds use the configured per-link bandwidth as a simple aggregate traffic proxy and exclude compute and topology contention.
