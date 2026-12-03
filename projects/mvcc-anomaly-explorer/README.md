# MVCC Snapshot-Isolation Anomaly Explorer

This Rust CLI analyzes explicit transaction histories without connecting to a database. Each JSONL record supplies the transactions, their start snapshots, ordered reads and writes, and the candidate commit order.

The analyzer resolves every read to the newest committed version at or before its snapshot. A transaction also sees its own earlier writes. Versions are identified by writer and commit-order position because schedules contain keys but no values.

At commit, first-committer-wins aborts a transaction if an earlier committed transaction wrote a key after its snapshot. The conflict graph includes write-read edges from a visible writer to a reader, anti-dependency edges from a reader to later writers, and write-write edges between writers. Cycles are reported with a shortest deterministic cycle. A two-transaction cycle made of anti-dependencies and disjoint writes is classified as write skew.

## Input

One schedule per non-empty JSONL line. A transaction snapshot is a count of visible commit-order positions. The first position is 1, and snapshot 0 sees only the initial database state. A snapshot must precede the transaction's own position.

```json
{"transactions":[{"id":"T1","snapshot":0,"operations":[{"op":"read","key":"x"},{"op":"write","key":"y"}]},{"id":"T2","snapshot":0,"operations":[{"op":"read","key":"y"},{"op":"write","key":"x"}]}],"commit_order":["T1","T2"]}
```

Operations are `read` or `write`, each with a non-empty `key`. Transaction IDs must be unique, and `commit_order` must contain each transaction exactly once.

## Run

```sh
cargo run --offline --manifest-path projects/mvcc-anomaly-explorer/Cargo.toml -- projects/mvcc-anomaly-explorer/tests/fixtures/write-skew.jsonl
cargo run --offline --manifest-path projects/mvcc-anomaly-explorer/Cargo.toml -- - < schedules.jsonl
```

The CLI emits one deterministic JSON analysis per schedule. `--max-bytes` defaults to 1,048,576 and `--max-schedules` defaults to 10,000. Each schedule is limited to 12 transactions and 256 operations total. Analysis output includes the batch schedule count and configured schedule limit in `bounds`.

Findings use `serializable`, `write_skew`, `serialization_cycle`, and `first_committer_wins_abort` classifications. Each finding includes transaction IDs as a witness, a replayable `witness_schedule`, a directed cycle when present, and an explanation naming the conflict edges. Anomaly witnesses keep only the operations needed for the conflict edges and the writers needed for visible read versions. `read_observations` reports the visible writer and sequence for each read, with null for an initial version or commit sequence for a transaction's own uncommitted write.

## Verification

```sh
cargo test --manifest-path projects/mvcc-anomaly-explorer/Cargo.toml --offline
cargo clippy --manifest-path projects/mvcc-anomaly-explorer/Cargo.toml --offline --all-targets -- -D warnings
```
