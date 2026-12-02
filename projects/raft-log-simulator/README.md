# Raft log simulator

A deterministic, event-driven Raft teaching simulator for elections, append replication, commit prefixes, recovery, and joint-consensus membership changes. Scenarios are JSONL, one object per independent run.

Run a scenario file with `cargo run --release < scenarios/membership-transition.jsonl`. Each output line is a JSON report containing the ordered event trace, node state, active membership, aggregate metrics, and committed-prefix invariant results.

Run behavioral checks with `cargo test` and lint with `cargo clippy --all-targets -- -D warnings`.

Scenario fields include `seed`, unique `nodes`, `events`, and optional `faults`. Faults support deterministic message dropping (`drop_every`), delivery delay (`max_delay`), and sequence-dependent reordering (`reorder`). Actions are `elect`, `propose`, `isolate`, `crash`, `recover`, and `change_membership`. Membership changes record the old and new quorums in a joint configuration and commit only when both have a live majority.
