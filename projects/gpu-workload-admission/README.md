# GPU workload admission planner

Deterministic admission planning against GPU memory, compute, and isolation group constraints. Workloads are considered in priority-first or cost-aware order; rejected candidates include a stable reason. The planner reports resource utilization, aggregate preemption and fragmentation costs, and the fraction of offered work deferred as a starvation-risk indicator.

Run offline checks and strict lint with `cargo test --offline` and `cargo clippy --offline --all-targets -- -D warnings`. Plan a JSON scenario with `cargo run --offline -- --scenario scenario.json --strategy compare`. The scenario contains `device` (`memory_mb`, `compute_units`, `isolation_groups`) and `workloads` (`id`, `memory_mb`, `compute_units`, `duration`, `priority`, `isolation_group`, `preemptible`, `preemption_cost`).
