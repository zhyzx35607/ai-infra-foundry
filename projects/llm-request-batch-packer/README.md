# LLM Inference Request Batch Packer

A model-server-independent Rust library and JSON CLI for grouping inference requests under sequence, token, queue-delay, and deadline constraints. A request reserves its prompt tokens plus its output budget. Each batch's padded token count is its largest reservation multiplied by its sequence count.

The `greedy` strategy considers requests by arrival time, then deadline and ID, and uses the earliest compatible batch. The `best_fit` strategy orders requests by reservation size and chooses the compatible batch with the least remaining token capacity. Both strategies use deterministic tie-breaking.

Each report includes per-batch token utilization and padding waste, aggregate utilization, estimated queue delay and completion time for each request, deadline violations, and a placement explanation.

Run the offline test suite and strict lint with `cargo test --offline` and `cargo clippy --offline --all-targets -- -D warnings` from this directory. Format with `cargo fmt --check`.

Run a comparison with `cargo run --offline -- --seed 42 --count 100`. Sweep request counts with `cargo run --offline -- --seed 42 --sweep-counts 50,100,250`. Capacity and timing fields can be set with the corresponding `--max-*`, `--service-ms-per-token`, and `--launch-overhead-ms` options. Output is JSON on stdout.
