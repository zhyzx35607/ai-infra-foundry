# SQL lock conflict simulator

Deterministic discrete event model for shared/exclusive locks, queued requests, lock upgrades, wait-for cycles and victim selection. Transactions are begun explicitly; locks are retained until release, commit, or the request's bounded `hold` duration expires. The model is intentionally independent of a live database.

Run JSONL schedules with `cargo run --offline --manifest-path projects/sql-lock-conflict-sim/Cargo.toml -- run fixtures/deadlock.jsonl`. The first JSONL object supplies policy settings; subsequent lines are actions. Use the `generate` command with a JSON workload containing `generated` parameters to create seeded contention (`... generate unused 42 fixtures/generated.json`). Output is one stable JSON report.

Actions are `begin`, `acquire` (`shared` or `exclusive`, optional `at` and `hold`), `release`, and `commit`. Policies are `fairness` (`fifo` or `compatible_readers`), `isolation` (`read_committed`, `repeatable_read`, `serializable`), and `victim_policy` (`lowest_id`, `youngest`). Isolation is recorded as workload context; lock compatibility is represented directly by the requested lock mode.
