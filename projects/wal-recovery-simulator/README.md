# WAL Recovery Simulator

This Rust crate models an append-only write-ahead log without running a
database. A record has a transaction ID, a global sequence number starting at
1, a typed `put`, `delete`, or `commit` operation, and a 32-bit FNV-1a checksum.
The checksum covers the IDs, sequence, operation tag, and length-prefixed UTF-8
keys and values. It detects accidental corruption; it is not an authentication
or cryptographic integrity mechanism.

Recovery requires contiguous sequence numbers and valid checksums. It stages
each transaction's operations and applies them atomically only at a valid
commit marker. An incomplete tail is discarded. A malformed, reordered, or
corrupt record is reported as a violation and poisons its transaction, so a
later marker cannot commit only part of that transaction. Other valid
transactions can still be recovered. Transaction IDs are unique within one
log, including after commit.

The CLI accepts either a JSON array of records or JSONL with one record per
line. Invalid JSONL lines (including a truncated final line) are added to the
violation list while valid records are still analyzed. If a JSON array is torn,
complete record objects before the damaged tail are retained and the parse
problem is included in the violation list.

```sh
cargo test --offline --manifest-path projects/wal-recovery-simulator/Cargo.toml
cargo clippy --offline --manifest-path projects/wal-recovery-simulator/Cargo.toml --all-targets -- -D warnings
cargo run --offline --manifest-path projects/wal-recovery-simulator/Cargo.toml -- records.json
cargo run --offline --manifest-path projects/wal-recovery-simulator/Cargo.toml -- records.json --schedule --require-fsync --write-step 2 --fsync-step 3
```

Recovery emits the reconstructed key/value state, committed transaction IDs,
discarded typed records, log violations, and durability violations as JSON.
Schedule mode emits the recovery report for each crash point, plus the assumed
durable record prefix. Transactions whose commit marker is in the durable
prefix are treated as acknowledged at that point; a missing recovered
transaction is reported as a durability violation. An append point with
`--require-fsync` has no acknowledged transactions because the required flush
has not completed.
Write and fsync intervals are independently configurable; `0` disables that
boundary class. Every schedule also includes a final commit point.

Each crash point is evaluated independently. An append point models a crash
with no flush completing at that point: with `--require-fsync`, none of its
newly written records survive; otherwise appended records are assumed durable.
A flush point makes the prefix through its record count durable. A commit point
means the protocol completed its required commit durability boundary through
the indicated record before acknowledging the commit. These are explicit
simulation assumptions for comparing protocols, not claims about a particular
filesystem or storage device.
