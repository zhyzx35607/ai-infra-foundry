# Replay-safe SSE client

A standalone Go core for consuming server-sent events with explicit, durable cursor commits. `Parser` accepts arbitrary byte fragments and bounds both an unfinished line and a pending event. `Client` reconnects through a context-aware `Transport`, passes accepted events to a handler, and commits a non-empty event ID only after the handler succeeds. A handler error therefore leaves the event eligible for replay. Repeated IDs equal to the committed cursor are suppressed. Retry fields update the reconnect delay, which otherwise doubles up to `MaxRetry`.

`CheckpointStore` keeps cursor persistence separate from delivery. `FileCheckpointStore` writes a private temporary file, syncs it, renames it atomically, and syncs the containing directory. A `GapError` stops consumption unless an `OnGap` callback accepts it; an accepted `Earliest` value is treated as the safe resume cursor immediately before the first event the server can retain.

IDs are opaque by default. Applications with ordered cursors can set `ClientConfig.CompareIDs`; `NumericIDOrder` provides a decimal implementation to suppress older events. To detect missing values, set `DetectGap`; `NumericIDGap` reports decimal jumps greater than one and routes them through `OnGap` (or stops the run when no gap handler is configured).

Run validation from this directory:

```sh
go test -race ./...
go vet ./...
go run ./cmd/replay -fixture fixtures/replay.json -checkpoint fixtures/replay.checkpoint
```

The replay fixture is JSON with a sequence of transport opens. Each open is either a `gap` (with `earliest`) or `chunks` (an array of strings concatenated as the response body). Keeping each fragment separate exercises parser behavior across network chunk boundaries. The harness prints accepted gaps, delivered events in order, and the final persisted cursor. The included fixture starts with a retention gap, splits a CRLF and multiline event across chunks, repeats an ID, and carries a retry directive. Its summary is deterministic: cursor `3`, delivered IDs `[2 3]`.
