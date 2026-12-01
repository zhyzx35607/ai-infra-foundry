# JSONL Transaction Engine

A local append-only event store with atomic batches, checksummed versioned frames, monotonic record and transaction IDs, recovery, and in-memory secondary indexes. The file uses one newline-terminated JSON frame per transaction. A frame is visible only after its complete line is present and its CRC-32 checksum and sequence metadata validate. A final unterminated line is treated as a torn write and truncated during open. Invalid complete frames fail recovery.

## Durability

`none` skips sync calls, `batch` syncs once after each appended transaction batch, and `always` syncs before acknowledging each append operation. A transaction batch is encoded as one frame. Unsynced writes can be lost after a process or host failure. Open options determine which fields are indexed. Indexes are rebuilt from the committed log on every open.

## Commands

```sh
go run ./cmd/journal append -file state.jsonl -indexes kind,agent -json '{"kind":"step","agent":"worker-1"}'
go run ./cmd/journal query -file state.jsonl -indexes kind -field kind -value '"step"'
go run ./cmd/journal query -file state.jsonl -from 10 -to 20
go run ./cmd/journal inspect -file state.jsonl -indexes kind
go run ./cmd/journal recover -file state.jsonl -indexes kind
go run ./cmd/journal benchmark -records 10000
```

Equality queries require the requested field to be listed in `-indexes`. Range queries use the sequence-ordered in-memory record set. The benchmark creates deterministic `group` data and reports indexed versus scan timings, append throughput, recovery duration, and estimated index bytes.

## Verification

```sh
go test ./...
go vet ./...
go run ./cmd/journal benchmark -records 10000
```
