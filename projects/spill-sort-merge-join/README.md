# Spill sort and merge join

This Go module implements a small external-sort and merge-join engine for rows with nullable integer or string keys and string payloads. Sort order explicitly chooses null placement and binary or case-folded string collation. Stable sorting preserves source order within equal keys.

The sorter forms memory-budgeted runs, stores length-prefixed records, and merges runs in bounded fan-in passes. The join operators sort both inputs and handle duplicate groups with a rewindable disk-backed group store. Inner and left joins treat null keys as non-matching. Temporary files are created beneath the configured project-local temporary directory and removed when a result is closed or an operation fails.

Run the behavioral tests and static checks from this directory:

```sh
go test ./...
go vet ./...
go build ./cmd/spilljoin
```

Generate and sort seeded rows:

```sh
go run ./cmd/spilljoin sort --seed 46 --rows 100000 --memory-bytes 1048576 --fan-in 8
```

Execute an inner or left merge join:

```sh
go run ./cmd/spilljoin join --mode left --seed 46 --rows 100000 --memory-bytes 1048576 --fan-in 8
```

The verification command compares stable sorting and duplicate-aware joins with in-memory oracles, checks the accounted buffer budget, and injects cancellation to verify spill cleanup:

```sh
go run ./cmd/spilljoin verify --seed 46 --rows 100000 --memory-bytes 1048576 --fan-in 8
```

Every command reports accounted working bytes, spill bytes, merge passes, and output cardinality. Temporary command files are created in this project and removed before exit.
