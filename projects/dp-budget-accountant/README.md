# Composable DP Budget Accountant

Deterministic Rust library and CLI for bounded release schedules. Gaussian sensitivity is 1 for add/remove and 2 for replace-one adjacency; sampled Gaussian uses the conservative Poisson-subsampling RDP bound at order 16. Randomized response takes its per-release epsilon directly. RDP conversion is `epsilon(alpha) + ln(1/delta)/(alpha-1)`; basic composition uses the classical Gaussian bound plus pure-DP sequential composition.

Input is one JSON schedule (also accepts stdin with `-`): target_delta in (0,1), optional positive target_epsilon, and 1..10,000 releases each with bounded id/count, explicit adjacency, and either `{ "type":"gaussian", "sigma":N, "sampling_rate":Q? }` or `{ "type":"randomized_response", "epsilon":N }`.

Run with `cargo run --offline --manifest-path Cargo.toml -- fixtures/workload.json renyi`. `basic` selects basic sequential composition. Output is stable pretty JSON, includes each release's contribution and cumulative bound, and ranks up to three dominant contributors. `scripts/benchmark.sh` compares basic and RDP reporting at increasing release counts.
