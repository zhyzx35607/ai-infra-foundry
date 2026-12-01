# Kernel Shape Planner

An offline Rust planner that groups observed tensor workloads into dispatch families. It normalizes dimensions to configurable power-of-two buckets, enforces family-count and padding-waste budgets, and reports shape/frequency coverage and fallback cost. It does not compile or execute device code.

Run `cargo run --manifest-path Cargo.toml -- generate 42` for a seeded comparison across family budgets. For observed data, pass a JSON array of `Workload` records to the binary. Each record has `id`, `operation`, `dimensions`, `strides`, `dtype`, `frequency`, and optional `latency_us`.
