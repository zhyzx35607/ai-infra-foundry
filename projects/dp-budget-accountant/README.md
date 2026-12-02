# Composable DP Budget Accountant

Deterministic Rust library and CLI for bounded release schedules. Every release declares `add_remove` or `replace_one` adjacency. Gaussian sensitivity is 1 for add/remove and 2 for replace-one. Optional Poisson sampling uses an integer-order 16 subsampled-Gaussian RDP bound. Randomized response accepts its pure-DP epsilon directly.

The `basic` method composes classical Gaussian bounds after splitting the target delta across all release instances, and adds pure-DP randomized-response epsilon. The `renyi` method composes order-16 RDP and converts it with `ln(1/delta)/(alpha-1)`. Reports include per-release and cumulative epsilon, up to three dominant contributors, feasibility, and budget diagnostics.

Inputs are bounded to 8 MiB and contain 1..10,000 uniquely named releases. A release count is bounded to 1,000,000. JSON is the default. JSONL mode accepts exactly one non-empty schedule record, with a 1 MiB line limit. For example, run `cargo run --offline --manifest-path Cargo.toml -- fixtures/workload.json renyi` or pipe one record with `cargo run --offline --manifest-path Cargo.toml -- - basic jsonl`.

Run the deterministic synthetic release-count benchmark with `scripts/benchmark.sh`. It generates 10, 100, 1,000, and 10,000 release workloads and reports both composition methods' elapsed time.
