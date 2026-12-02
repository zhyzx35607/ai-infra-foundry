# Raft Log Consistency Auditor

Offline, read-only audit and conservative repair planner for node log snapshots. Input is a single JSON document capped at 64 MiB. Version 1 contains at most 256 uniquely named nodes and at most one million entries per node; indices are bounded to 10^12. Every entry is an `{index, term}` pair, indices after a snapshot must be contiguous, and terms cannot decrease.

```json
{"version":1,"nodes":[
  {"id":"n1","commit_index":2,"snapshot":{"index":0,"term":0},"entries":[{"index":1,"term":1},{"index":2,"term":1},{"index":3,"term":2}]},
  {"id":"n2","commit_index":2,"snapshot":{"index":0,"term":0},"entries":[{"index":1,"term":1},{"index":2,"term":1},{"index":3,"term":3}]}
]}
```

The report sorts nodes and actions deterministically, groups conflicting index/term evidence, marks missing suffixes and snapshots that hide committed history, and calculates the highest prefix whose terms are present and agree on every node through the minimum reported commit index. A truncation is emitted only for a conflict strictly above every node's reported commit index. Ambiguous committed conflicts are blocked and never repaired automatically. Replication is planned only when observed logs agree. `check_invariants` independently rejects any truncation touching an index at or below any reported commit index.

```sh
cargo test --offline --manifest-path projects/raft-log-consistency-auditor/Cargo.toml
cargo clippy --offline --manifest-path projects/raft-log-consistency-auditor/Cargo.toml --all-targets --all-features -- -D warnings
cargo run --offline --manifest-path projects/raft-log-consistency-auditor/Cargo.toml -- input.json
```
