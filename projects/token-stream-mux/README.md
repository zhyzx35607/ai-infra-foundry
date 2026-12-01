# Token Stream Mux

A dependency-free Go package for parsing server-sent events and relaying ordered events through bounded per-client queues. The parser accepts arbitrary chunk boundaries, comments, multiline data, CRLF, IDs, event names, retry values, and EOF flushes. `Stream` tracks queued payload bytes and supports blocking backpressure or client cancellation policies.

Run checks from this directory:

```sh
go test -race ./...
go vet ./...
go run ./cmd/demo
```

The demo serves fragmented synthetic events at `http://localhost:8080/events`. `RunUpstream` connects an incremental parser to a stream queue; clients use `Relay` with any `io.Writer`, keeping transport details outside the core API.
