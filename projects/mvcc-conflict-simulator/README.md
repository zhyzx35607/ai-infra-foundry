# MVCC conflict simulator

A deterministic snapshot-isolation simulator for transaction read/write sets, version visibility, commit-time write-write checks, and write-skew evidence. It has no third-party dependencies.

## Run

From this directory:

```sh
cargo run --offline -- --seed 42 6
cargo run --offline -- < schedule.jsonl
cargo test --offline
cargo clippy --offline -- -D warnings
```

The seeded command writes replayable operation records, one JSON object per line. The input format accepts `read`, `write`, `assert_eq`, `assert_at_least`, and `assert_sum_at_most` operations. Example:

```jsonl
{"tx":"left","op":"assert_sum_at_most","keys":["a","b"],"value":1}
{"tx":"left","op":"write","key":"a","value":0}
{"tx":"right","op":"assert_sum_at_most","keys":["a","b"],"value":1}
{"tx":"right","op":"write","key":"b","value":0}
```

Transactions begin in first-appearance order and each receives a deterministic snapshot timestamp before any commits. Operations in one transaction are evaluated against that snapshot. The engine stages writes, applies the selected commit order, and rejects a writer if a newer version of one of its write keys has committed since its snapshot. This permits disjoint write skew under snapshot isolation. The JSONL CLI uses the schedule order and `AbortLaterWriter` policy. Its summary includes deterministic transaction statuses and anomaly evidence.

The library API exposes `Schedule`, `CommitOrder` (`Schedule`, `ReverseSchedule`, or `TransactionId`), and `ConflictPolicy` (`AbortLaterWriter` or `AbortAllConflicting`). It also exposes snapshots, read and write sets, predicate observations, version chains, and anomaly reports for callers that need more than the CLI summary.
