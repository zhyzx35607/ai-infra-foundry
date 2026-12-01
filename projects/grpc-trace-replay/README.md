# gRPC trace replay

Deterministic replay for bounded, sanitized RPC traces. Payload bytes are synthesized as zero-filled buffers. Fixture references are validated as safe relative identifiers and are never read by the core. Implement `Transport` and `GrpcTransport` to connect an HTTP/2 gRPC client.

## JSONL schema, version 1

Each line is a record with `version`, `id`, `method`, `start_ms`, `duration_ms`, and optional `payload_bytes`, `fixture`, `status`, `deadline_ms`, `retry` (`attempt`, `max_attempts`, `backoff_ms`), and `cancel_after_ms`. Trace data must contain sanitized metadata and no credentials or raw request payloads.

```json
{"version":1,"id":"sample-1","method":"/demo.Echo/Call","start_ms":0,"duration_ms":8,"payload_bytes":128,"status":"OK","deadline_ms":20,"retry":{"attempt":0,"max_attempts":1,"backoff_ms":0}}
```

Run `cargo run --manifest-path projects/grpc-trace-replay/Cargo.toml -- replay projects/grpc-trace-replay/traces/seeded.jsonl`. Limits include payload bytes, concurrent calls, and time scale in thousandths.
