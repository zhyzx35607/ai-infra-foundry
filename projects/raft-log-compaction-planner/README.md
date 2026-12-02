# Raft Log Compaction and Snapshot Budget Planner

Deterministic, bounded scenario planner for estimating Raft log growth, snapshot work, follower catch-up, and storage-cap risk.

Run `cargo run --offline -- --input scenario.json` for JSON, or add `--text` for a concise report. Without `--input`, JSON is read from stdin. Workload `variability` is in `[0, 2]`; zero uses a steady integer rate, while nonzero values apply deterministic seeded per-second variation. The simulator processes at most 2,000,000 generated entries and 10,000,000 seconds.

Input shape:

```json
{
  "workload": {"duration_seconds": 3600, "entries_per_second": 100, "entry_size_bytes": 512, "seed": 42, "variability": 0.2},
  "cluster": {"followers": [{"name": "follower-a", "lag_entries": 0, "replication_entries_per_second": 150}], "snapshot_interval_seconds": 300, "retained_entries": 50000, "max_log_bytes": 1073741824, "snapshot_base_bytes": 1048576, "snapshot_entry_bytes": 512}
}
```

Snapshots occur at interval boundaries and compact the retained suffix to `retained_entries`; their cost includes a fixed base plus bytes per compacted entry. Followers consume replication capacity each second after new entries arrive. A lag beyond the retained suffix requires snapshot-assisted catch-up. This is a planning approximation, not a consensus protocol implementation.
