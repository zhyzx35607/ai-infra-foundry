# WAL Group-Commit Throughput Planner

A deterministic discrete-event model for commit arrivals, flush costs, batch formation, and acknowledgment durability. It estimates policy trade-offs without modeling crash recovery.

`every_commit` synchronously flushes each commit and acknowledges only after that flush. `group_commit` waits for the batch limit or the first commit's batching deadline, then acknowledges every member after the shared flush. `periodic` flushes pending commits on periodic boundaries and acknowledges after the corresponding flush. Thus every policy models durable acknowledgment, while the batching policy controls when that durability point is reached.

Arrival gaps are seeded exponential samples from the configured mean write rate. Flush costs may be fixed or seeded uniform samples. Event ties are deterministic. Queue-delay metrics measure arrival-to-flush-start. Durability delay measures arrival-to-flush-completion.

Run a policy sweep with:

```sh
cargo run --manifest-path projects/wal-group-commit-planner/Cargo.toml --offline -- --config projects/wal-group-commit-planner/config.example.json --batch-from 1 --batch-to 32 --delay-from-ms 0 --delay-to-ms 4 --delay-step-ms 0.5 --output results.json
```

Results are JSON rows containing each effective configuration, flush count, mean commits per flush, throughput, queue-delay percentiles, timeout-driven partial flush count, and p99 durability delay. `cargo test --manifest-path projects/wal-group-commit-planner/Cargo.toml --offline` runs behavioral checks.
