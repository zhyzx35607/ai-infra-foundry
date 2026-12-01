# Linux Cgroup Resource Planner

Offline planner for translating workload demands into Linux cgroup v2 settings. It validates host aggregate capacity, unit conversions, supported weight ranges, and parent ceilings without accessing the host.

Input is a JSON object with `host`, `workloads`, and optional `policies`. CPU demand and policy `cpu_max` values are expressed in cores. Memory demand is expressed in MiB and converted to bytes with checked arithmetic. `cpu_weight` follows the cgroup v2 range 1 through 10000. Plans are sorted by workload ID and diagnostics by path and code.

Run `cargo run --manifest-path projects/cgroup-resource-planner/Cargo.toml < fixtures/feasible.json` to plan. Run `cargo run --manifest-path projects/cgroup-resource-planner/Cargo.toml sweep` for deterministic synthetic aggregate-capacity scenarios.
