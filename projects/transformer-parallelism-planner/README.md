# Transformer Parallelism Communication-Cost Planner

This standalone Rust CLI screens transformer training layouts using a deterministic analytical model. It estimates model state, activations, optimizer and gradient storage, compute time, collective and pipeline communication, feasibility against per-device memory, and likely bottlenecks. Results are sorted with feasible plans first, then by estimated step time.

Run `planner [input.json]`; omitting the path reads JSON from stdin. The input has `model` (`layers`, `hidden_size`, `attention_heads`, `ffn_size`, `vocab_size`), `workload` (`batch_size`, `sequence_length`), `precision` (`bytes_per_parameter`), `topology` (`devices` with `name`, `memory_bytes`, `compute_tflops`, and `interconnect` with `bandwidth_bytes_per_second`, `latency_seconds`), and `candidates` with `name`, `data_parallel`, `tensor_parallel`, `pipeline_parallel`, `expert_parallel`, and `microbatches`. See `tests/fixtures/base.json` for a complete example.

The model estimates a dense transformer parameter count from architecture dimensions, uses ring collective formulas, applies a fill/drain bubble approximation for pipelines, and reports per-rank model state and activation bytes. Since this input schema does not describe MoE expert-layer dimensions, expert parallelism is represented as activation exchange traffic and does not divide dense parameter memory. Pipeline parameter residency uses a conservative peak estimate that does not assume stage weights can be evicted. Cost values are screening estimates; they do not model overlap, contention between simultaneous collectives, kernel efficiency, or link-by-link topology routes.

Validate with `cargo test --offline` and `cargo clippy --offline --all-targets -- -D warnings` from this directory.
