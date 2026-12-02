# Linux Memory-Pressure and OOM Risk Planner

Offline deterministic planner for cgroup-style configured memory limits and per-step demand. Demand consists of anonymous working set, file page cache, and optional competing parent-cgroup demand. `memory_limit_bytes` is configured capacity; it is deliberately reported separately from the demand series. This is a planning model, not an estimate of Linux kernel OOM selection or PSI behavior.

Input is one JSON `Scenario` on stdin. `steps` is bounded to 100,000. Workload `working_set_bytes` and non-empty `page_cache_bytes` must cover every step. `cache_reclaimability` and scenario `reclaim_rate` are fractions from zero to one. At each step, modeled reclaim equals reclaimable page cache times the reclaim rate. A step is over limit when residual demand exceeds the parent limit (or the sum of workload limits when no parent limit is supplied); `hysteresis_steps` consecutive over-limit samples produce OOM-risk samples.

Run `cargo run --offline --manifest-path projects/memory-pressure-planner/Cargo.toml -- --synthetic` for generated demand or add `--sweep` for comparisons across parent limits. Pipe any fixture into the binary for a deterministic trace, for example `cargo run --offline --manifest-path projects/memory-pressure-planner/Cargo.toml < projects/memory-pressure-planner/fixtures/sustained-overcommit.json`.

Output includes configured limit, peak observed and residual demand, minimum headroom, risk score, flagged steps, per-step trace, and counterfactual sensitivity deltas for each workload working-set and reclaimability assumption.
