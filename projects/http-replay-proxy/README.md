# Deterministic HTTP replay proxy

A local Go reverse proxy that captures bounded, redacted HTTP interactions into a durable append-only store, or replays recorded responses without contacting an upstream. Request keys combine method, canonical URL, selected headers, and body digest. Replay selects the earliest recorded matching interaction; a miss returns `404 Not Found` with an explicit JSON error.

## Run

```sh
cd projects/http-replay-proxy
go test -race ./...
go vet ./...
go run ./cmd/http-replay-proxy -mode capture -listen 127.0.0.1:8080 -upstream http://127.0.0.1:9000 -store ./capture.log
# Replay uses the same store and never contacts the upstream:
go run ./cmd/http-replay-proxy -mode replay -listen 127.0.0.1:8080 -store ./capture.log
```

The command also accepts `-max-body-bytes`, `-max-record-bytes`, `-redact-header`, and `-redact-pattern` (regular expressions applied to request and response bodies). Repeated redaction flags are allowed. Header redaction removes values before persistence; body patterns replace matching text. Each replacement is recorded as a structured redaction decision. Set `-key-header` repeatedly to incorporate selected request headers into deterministic keys. Authorization and cookie headers are redacted by default. Relative proxy requests are keyed with their target `Host` and scheme, so replay clients must send the same target host, scheme, selected headers, and body as capture. The replay mode does not require an upstream URL and never contacts one.

`GET /__replay/coverage` reports record counts and unique keys; `GET /__replay/misses` reports explicit replay misses; `GET /__replay/integrity` verifies and reports store integrity. These endpoints are local proxy management routes and are not forwarded upstream. The store recovers every complete checksum-valid record and discards a malformed or truncated final record when opened.

For offline store inspection, run `go run ./cmd/http-replay-proxy -store ./capture.log -inspect coverage` or `-inspect integrity`. Coverage and misses during a running replay session are available from the management endpoints; miss counters are process-local.
