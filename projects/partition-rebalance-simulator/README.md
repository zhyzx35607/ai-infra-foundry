# Partition Rebalance Simulator

Deterministic range, round-robin, and sticky assignment simulator with topic subscriptions (`[]` means all partitions; `"*"` also matches all). Input JSON fields are `partitions`, `consumers` (`id`, optional `subscriptions`), `prior_ownership`, and optional membership `events` (`action`: `join`/`leave`, `consumer`).

Run `cargo run --offline --manifest-path projects/partition-rebalance-simulator/Cargo.toml -- --seed 42 --partitions 12 --consumers 3`; pass `--strategy range|round_robin|sticky|all`. Alternatively provide workload JSON on stdin or with `--input FILE`. Output is a JSON array of reports containing per-step ownership, moved partitions, gaps, and consumer loads.
