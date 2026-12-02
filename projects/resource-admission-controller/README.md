# Resource Admission Controller

A deterministic admission engine and JSONL trace replayer for accelerator memory, CPU, host memory, and per-tenant active concurrency. Reservations are all-or-nothing; requests that cannot run are queued by descending priority and FIFO arrival order. The preemption policy can evict only strictly lower-priority active workloads, and reports each displacement. Timed reservations expire when the trace reaches their end time.

Run `cargo run --offline --manifest-path projects/resource-admission-controller/Cargo.toml -- --config projects/resource-admission-controller/config.example.json --trace projects/resource-admission-controller/fixtures/seeded-multitenant.jsonl`.

JSONL operations are `admit` (`at_ms`, `workload`), `release` (`at_ms`, `id`), and `advance` (`at_ms`). The report contains ordered decisions, final utilization, per-tenant admitted/rejected/wait totals, and global mean wait. Deadlines are validated as typed optional workload metadata and are retained in traces; they do not yet cause automatic cancellation. Set `max_wait_ms` to zero to reject a non-fitting workload immediately; positive values enable queueing (expiry-on-wait is enforced when subsequent trace operations arrive).
