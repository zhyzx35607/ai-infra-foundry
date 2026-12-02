# Resumable multipart upload state engine

This dependency-free Go module reduces JSONL lifecycle events into a deterministic upload snapshot. It models open, completing, completed, aborted, and expired uploads, numbered parts with checksum metadata, idempotent event delivery, conflicting part retries, completion recovery, abort fencing, and expiry.

Event types are `create`, `part`, `complete_start`, `complete`, `abort`, and `expire`. A completion is deliberately split into start and finish so replay can inspect an interrupted completion as `completing`. Event IDs deduplicate redelivery. A repeated part number is accepted only when its idempotency key, ETag, and checksum match.

Run `go test ./...` and `go vet ./...` from this directory. Inspect a stream with `go run ./cmd/multipart-inspect -input fixtures/lifecycle.jsonl`, or use `-input -` for standard input. The CLI prints a stable snapshot SHA-256, incomplete uploads, conflicting retries, and rejected transitions.
