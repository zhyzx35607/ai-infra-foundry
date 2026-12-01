# Raft Log Auditor

A standalone Go tool for checking offline Raft-style node artifacts. It validates bounded JSON inputs, per-node continuity and term monotonicity, snapshot/log boundaries, commit bounds, and agreement across the committed prefix.

## Artifact formats

Each node directory contains a required `log.jsonl` and an optional `snapshot.json`. JSON objects reject unknown fields and trailing JSON values.

Each non-empty JSONL line is a record with a positive `index`, positive `term`, and optional string `type`:

```json
{"index":1,"term":1,"type":"command"}
```

The snapshot is one JSON object. `last_included_index` and `last_included_term` describe the snapshot boundary. `commit_index` is the node's commit index and must be at least the snapshot index.

```json
{"last_included_index":10,"last_included_term":3,"commit_index":12}
```

When no snapshot exists, log continuity starts at index 1. With a snapshot, the first log record must immediately follow its included index. Committed prefix comparisons cover indexes available from the snapshot/log artifacts through the lowest commit index among the supplied nodes. A record identity is its term and optional type.

## Usage

```sh
go run ./cmd/raft-log-auditor node-a node-b
```

The command prints deterministic JSON. It exits 0 for a clean audit, 1 when consistency diagnostics are present, and 2 for invalid input or usage. Limits can be changed with `-max-log-bytes`, `-max-snapshot-bytes`, `-max-line-bytes`, and `-max-records`.

## Fixtures

`testdata/valid` contains a matching two-node snapshot and log set. `testdata/divergent` contains a committed term conflict at index 2.
