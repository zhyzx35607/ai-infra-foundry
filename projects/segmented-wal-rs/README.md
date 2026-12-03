# Segmented WAL

`segmented-wal-rs` is a small append-only write-ahead log for ordered durable records. It stores records in bounded segment files, rotates when the next encoded record would exceed the configured segment limit, and scans the log in sequence order during recovery.

## On-disk format

Every segment begins with a fixed-size header containing the format magic, format version, segment identifier, first sequence number, and a checksum. Records use a framed representation with a payload length, monotonically increasing sequence number, and CRC32 covering the sequence and payload. The configured maximum record size is checked before a record is written. Readers reject unsupported versions, invalid lengths, sequence gaps, and checksum mismatches.

The CRC detects accidental corruption; it is not an authentication mechanism. The format is versioned so future readers can reject or explicitly migrate incompatible encodings rather than silently misread them.

## Durability and recovery

`WalConfig` sets the segment-size limit, maximum payload size, and a `Durability` policy:

- `SyncEach` waits for the segment's data to be synchronized before acknowledging each append.
- `Buffered` acknowledges after writing to the operating system and relies on an explicit `sync()` call for a durability boundary.
- `GroupCommit { max_batch, max_delay }` lets concurrent appenders share a synchronization; each caller is acknowledged after its record is covered by that sync.

`Wal::append` returns the record's sequence number. Sequence allocation and record writes are serialized, preserving append order. Call `Wal::sync` to establish a durability boundary for pending writes where the selected policy permits buffering.

The recovery scanner distinguishes a torn final write from committed-data corruption. A short final record at the end of the newest segment is an incomplete tail and `recover` truncates it to the last complete record. A complete record with a bad checksum or unexpected sequence is reported as corruption, including when it is the last complete record. An incomplete record in an earlier segment is also corruption because later segment data follows it. `inspect` scans without modifying files; `recover` applies only the safe final-tail truncation and returns a summary. `read_all` returns validated records in sequence order.

## Library use

```rust,no_run
use std::time::Duration;
use segmented_wal_rs::{Durability, Wal, WalConfig};

let config = WalConfig {
    segment_size: 1024 * 1024,
    max_record_size: 64 * 1024,
    durability: Durability::GroupCommit {
        max_batch: 64,
        max_delay: Duration::from_millis(5),
    },
};
let wal = Wal::open("./data/wal", config)?;
let sequence = wal.append(b"transaction committed")?;
wal.sync()?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

## CLI

The binary provides these commands:

```sh
cargo run --manifest-path projects/segmented-wal-rs/Cargo.toml -- append --dir ./data/wal --text 'hello'
cargo run --manifest-path projects/segmented-wal-rs/Cargo.toml -- inspect --dir ./data/wal
cargo run --manifest-path projects/segmented-wal-rs/Cargo.toml -- recover --dir ./data/wal
cargo run --manifest-path projects/segmented-wal-rs/Cargo.toml -- crash-verify --records 5000 --seed 79
```

`inspect` reports the validated record range, segment count, and scanned bytes. `recover` reports the same information and the number of tail bytes truncated. `crash-verify` runs an append workload in a child process, terminates it after a seeded acknowledgement point, then recovers the log and checks that all acknowledged records survived in order.

Run the behavioral and integration tests with:

```sh
cargo test --manifest-path projects/segmented-wal-rs/Cargo.toml
```
