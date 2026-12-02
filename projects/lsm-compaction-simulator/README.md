# LSM Compaction Policy Simulator

A deterministic Rust model for leveled and tiered LSM trees. Runs contain byte size, tombstone bytes, and inclusive key ranges. Compaction selects overlapping runs in the next level, drops tombstones once the configured density threshold is reached, and accounts input and output bytes separately. The compaction bandwidth budget limits input bytes processed per tick, with compaction jobs retaining progress across ticks. Ingest records exceeding the configured pending-byte threshold add one stall tick.

The JSONL workload and report formats use `version: 1`. Each workload line has a monotonic `tick` and a tagged operation. Ingest records accept `bytes`, `tombstone_bytes`, `min_key`, and `max_key`. Reports include cumulative ingest, query-read, compaction-read, and written byte counts, live and physical bytes, run count, compaction backlog, stall ticks, average read fanout, and write, read, and space amplification. Read amplification is average matching-run fanout. Space amplification is physical bytes divided by live bytes. Ingested non-tombstone bytes increase estimated live bytes and tombstone bytes delete the same amount of prior live data, clamped at zero. Write amplification counts flushed ingest bytes and compaction output bytes, while compaction input reads are not counted as writes.

## Build and verify

```sh
cargo test --manifest-path projects/lsm-compaction-simulator/Cargo.toml
cargo clippy --manifest-path projects/lsm-compaction-simulator/Cargo.toml --all-targets -- -D warnings
```

## CLI

```sh
lsm-compaction-simulator generate generator.json workload.jsonl
lsm-compaction-simulator simulate config.json workload.jsonl reports.jsonl
lsm-compaction-simulator sweep sweep.json sweep-results.jsonl
```

The generator config selects `steady_ingest`, `bursts`, or `deletion_heavy`, with a fixed seed, record count, ingest size, and query frequency. The sweep evaluates both policies across all three scenarios, the selected size ratios, and compaction-throughput values. Its JSONL output has one final cumulative report per parameter combination.

A minimal workload record looks like this:

```json
{"version":1,"tick":1,"operation":{"type":"ingest","bytes":4096,"tombstone_bytes":512,"min_key":100,"max_key":999}}
```

A config includes `version`, `policy` (`leveled` or `tiered`), `size_ratio`, `base_level_bytes`, `levels`, `compaction_bytes_per_tick`, `max_pending_bytes`, `tombstone_compaction_threshold`, and `initial_live_bytes`.
