# WAL Recovery Simulator

This crate models an append-only write-ahead log without running a database.
Each JSON record contains a transaction ID, a contiguous sequence number, a
typed `put`, `delete`, or `commit` operation, and an FNV-1a 32-bit checksum
covering the transaction ID, sequence number, and serialized operation.

Recovery applies operations only when their transaction has a valid commit
marker. Incomplete transactions are reported as discarded records. Sequence
gaps and checksum mismatches are reported in `violations` and the affected
records are excluded from replay.

```sh
cargo test --offline --manifest-path projects/wal-recovery-simulator/Cargo.toml
cargo run --offline --manifest-path projects/wal-recovery-simulator/Cargo.toml -- records.json
cargo run --offline --manifest-path projects/wal-recovery-simulator/Cargo.toml -- records.json --schedule --require-fsync
```

The schedule command emits append, flush, and commit crash cases. With
`--require-fsync`, an append-boundary crash exposes no records. A flush boundary
exposes the configured prefix, while commit exposes the complete supplied log.
Without `--require-fsync`, appended records are treated as durable. These
assumptions are explicit model parameters, not claims about a particular
filesystem or storage device.
