# OTLP/HTTP tail-sampling gateway

A standalone Go gateway for a documented OTLP/HTTP JSON trace subset. It holds spans until each trace's first-span deadline, applies deterministic error, duration, then trace-ID probability policies, and forwards sampled traces asynchronously to an upstream collector. This is a bounded, best-effort tail sampler: queued or in-flight exports are not durable, and overload, late spans, and upstream failures are counted explicitly.

## Run

```sh
go run ./cmd/gateway -listen :4318 -upstream http://127.0.0.1:4319/v1/traces
```

Send OTLP/HTTP JSON to `POST /v1/traces` with `Content-Type: application/json` (an optional UTF-8 charset is accepted) and identity content encoding. The accepted request shape is `resourceSpans[]` with `resource`, `schemaUrl`, `scopeSpans[]`, `scope`, `schemaUrl`, and `spans[]`. Span identifiers must be nonzero hexadecimal OTLP IDs (`traceId`: 32 digits, `spanId` and optional `parentSpanId`: 16 digits). `startTimeUnixNano` and `endTimeUnixNano` accept unsigned decimal strings or JSON integers. Canonical OTLP status enum names and numeric enum values are accepted. Unknown OTLP JSON fields are preserved when selected spans are exported. Resource and instrumentation-scope boundaries are retained. Protobuf media types, compressed bodies, and all other unsupported encodings are rejected. Requests are limited to 4 MiB by default.

The gateway closes a trace after `-decision-wait` from its first accepted span. Spans after that decision are rejected during the bounded late-span retention window. Once the resident trace or byte limit is reached, new traces are rejected and excess spans for resident traces are shed; partial acceptance is returned using OTLP `partialSuccess`. Decision order is error, duration, then probability. A trace is an error if any span has `status.code` equal to `STATUS_CODE_ERROR` (or numeric `2`), a nonempty `error.type` attribute, or an `http.response.status_code` of at least 500. Duration is the maximum accepted span end minus the minimum accepted span start, and qualifies at or above `-duration-threshold`. Probability hashes the lowercase trace ID with FNV-1a 64-bit and samples it when the hash modulo 1,000,000 is below `-probability-ppm`; this makes the choice stable across restarts. A zero threshold or probability disables that policy.

The sampler's resident-byte limit accounts for the retained span and resource/scope metadata plus conservative per-span bookkeeping. The request body limit separately bounds parsing input, and `-read-timeout` caps the time spent reading a request. Exported requests use a volatile bounded queue and bounded upstream batches; transient HTTP failures are retried up to `-upstream-retries`, while other failures and exhausted retries increment loss counters. Queue admission and upstream success are reported separately. Upstream OTLP partial-success responses count rejected spans separately; malformed responses are treated as failed exports and are not retried because the collector may already have processed the request. Neither queue admission nor an upstream acknowledgment means durable delivery.

The local `cmd/producer`, `cmd/collector`, and `cmd/gatewaycheck` programs demonstrate and verify request handling, timeout decisions, late spans, upstream failures, and overload behavior. See their `-h` output for options.

## Verify

```sh
go vet ./...
go test -race ./...
go build ./cmd/...
go run ./cmd/gatewaycheck --seed 731 --traces 5000 --max-resident-traces 128
```
