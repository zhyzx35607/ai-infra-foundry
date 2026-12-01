# Linux Cgroup Resource Planner

Offline planner for translating workload demands into Linux cgroup v2 settings. It validates host aggregate capacity, unit conversions, supported weight ranges, and parent ceilings without accessing the host.

Input is a JSON object with `host`, `workloads`, and optional `parent_limits`. CPU demand and ceilings are expressed in millicores. Memory is expressed in bytes. The library includes checked MiB and KiB conversion helpers. `cpu_weight` follows the cgroup v2 range 1 through 10000. Plans are sorted by workload name and diagnostics by subject and code.

Run `cargo run --manifest-path projects/cgroup-resource-planner/Cargo.toml < projects/cgroup-resource-planner/fixtures/feasible.json` to plan. Run `cargo run --manifest-path projects/cgroup-resource-planner/Cargo.toml -- --sweep` for deterministic synthetic aggregate-capacity scenarios.
