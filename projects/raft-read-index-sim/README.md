# Raft Read-Index Safety Simulator

The simulator models read-index confirmation against a fixed Raft membership. Inputs are JSON Lines, one scenario per line. Events at the same virtual timestamp are processed in their input order. A read captures the leader term and commit index when requested, counts the leader as its own acknowledgement, and completes only after a majority acknowledges in the same term. A leader or term change fails outstanding reads. Missing confirmation before the deadline times out.

```sh
cargo run --manifest-path projects/raft-read-index-sim/Cargo.toml < projects/raft-read-index-sim/scenarios/read-index.jsonl
```

Scenario shape:

```json
{"nodes":[1,2,3],"events":[{"type":"elect","at":0,"node":1,"term":1},{"type":"commit","at":1,"node":1,"index":5},{"type":"read","at":2,"id":"r1","node":1,"timeout":4},{"type":"ack","at":3,"read_id":"r1","node":2,"term":1}]}
```

Event types are `elect`, `commit`, `read`, and `ack`. Results include the captured leader term, required quorum, acknowledgement set, commit index, completion time, outcome, and a `safe` flag. A quorum confirmation without a nonzero term and committed index is reported as unsafe.
