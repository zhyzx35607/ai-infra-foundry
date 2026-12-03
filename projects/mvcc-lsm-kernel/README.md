# MVCC LSM Kernel

A dependency-free Rust storage kernel for a single process. It implements
sequence-numbered atomic batches, durable checksummed WAL frames, immutable
indexed sorted runs, manifest-based flush publication, snapshot reads, ordered
scans, tombstones, and two-run compaction. It intentionally omits networking,
background scheduling, multi-process locking, and broad query features.

An acknowledged batch is appended as one WAL frame and synchronized before the
memtable is changed. Flush writes a temporary run, synchronizes the run file,
renames it to its immutable name, synchronizes the database directory, writes
and synchronizes a temporary manifest, atomically renames the manifest, then
synchronizes the directory again. The old WAL is retained; recovery validates
all its frames and replays only sequences beyond the manifest checkpoint. A
physically incomplete final frame is truncated, while bad checksums, malformed
complete frames, and sequence gaps are reported as corruption.

Snapshots capture the current batch sequence. Compaction keeps every version
newer than the oldest live snapshot and the newest version at or before it for
each key. Tombstones are retained conservatively so an unmerged run cannot
resurrect an older value.

Run the focused verification suite and demo with:

```sh
cargo run --release -- verify --seed 45 --crash-cases 64
cargo run --release -- demo ./sample-db
```

The verifier injects deterministic stops at each flush publication boundary,
reopens each database, compares recovered contents against the acknowledged
batch oracle, checks snapshot stability across compaction, and proves that
interior WAL corruption is rejected. It also reports byte and run-read
amplification counters.
