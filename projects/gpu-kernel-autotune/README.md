# GPU kernel configuration planner

An offline Rust planner for comparing launch configurations against declared
device limits. It does not need a GPU and never presents an estimate as a
measurement.

## Input schema v1

Run `cargo run -- examples/workloads.json`. JSON is strict (unknown fields are
rejected). The top-level `schema_version` must be `1`. `workload` supplies a
name, positive element count, and bytes per element. `device` supplies maximum
block/grid dimensions, threads, per-block and per-SM shared memory, registers
per SM, threads/blocks per SM, and multiprocessor count. `resources` specifies
registers per thread and static shared memory. `search` contains up to 256
block sizes and 256 dynamic shared-memory choices. `timings` is optional and
bounded to 100,000 records; each record has workload name, exact `[x,1,1]`
block, dynamic shared memory, positive `latency_ms`, and sample count. An exact
timing match is labeled `measured`; all other feasible configurations use a
transparent synthetic estimate. The seed is retained for reproducible input
generation and does not introduce randomness into search.

The planner rejects candidates with a specific violated limit. Feasible
configurations include thread occupancy and register/shared-memory headroom.
Pareto membership means no other candidate is at least as good in latency,
occupancy, and both headroom measures while strictly better in one. Stable
tie-breaks make repeated runs byte-for-byte deterministic for the same input.
The CLI prints all rejected configurations and explicitly labels evidence.

## Verification

```sh
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings
cargo run -- examples/workloads.json
```
