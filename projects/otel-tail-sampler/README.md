# OTLP tail sampler

`otel-tail-sampler` accepts OTLP/HTTP protobuf trace exports at `/v1/traces`, buffers spans by trace ID, and makes one sampling decision per trace. Kept traces are forwarded as OTLP/HTTP protobuf to the configured upstream. It uses only the Go standard library.

Build and validate configuration:

```sh
go test ./...
go run ./cmd/otel-tail-sampler -validate -max-traces 10000 -max-bytes 67108864 -max-trace-bytes 1048576
```

Run the proxy with an OTLP/HTTP receiver as upstream:

```sh
go run ./cmd/otel-tail-sampler -listen :4318 -upstream http://collector:4318 -keep-errors -latency 500ms -keep-status 2 -keep-attribute tier=gold
```

Policy predicates compose with OR: an error span, configured status code, longest span duration at or above `-latency`, any matching `-keep-attribute key=value`, matching root-span `-keep-root-attribute key=value`, or deterministic trace-ID sampling with `-sample-rate 0.05 -seed 335` keeps the complete trace. Probabilistic sampling is stable across process restarts for a given seed. Traces without a matching policy are dropped when their idle timeout expires; the decision hook reports policy keep/drop, incomplete-timeout, shutdown, or overflow reasons. `/metrics` exposes Prometheus text counters and current buffered trace/byte gauges.

`-max-traces`, `-max-bytes`, and `-max-trace-bytes` bound all trace state. `-overflow oldest` evicts the globally oldest incomplete trace; `-overflow drop-newest` rejects the most recently observed trace. A trace exceeding its own byte limit is dropped as a whole. SIGINT/SIGTERM stops accepting requests and flushes buffered traces through the same policies within the shutdown deadline; unmatched traces are counted as shutdown drops. Requests are limited to 16 MiB.

The concurrent local load sender accepts `-url`, `-requests`, and `-concurrency`:

```sh
go run ./cmd/load -url http://127.0.0.1:4318/v1/traces -requests 500 -concurrency 16
```

`ReadJSONL` reads offline span records, one JSON object per line. Required fields are `trace_id` (32 hex characters), `span_id` (16 hex characters), `start` and `end` (RFC3339Nano); `parent_span_id`, `status` (OTel status code), and string `attributes` are optional. A zero/missing parent span ID marks the root. Invalid IDs, timestamps, and reversed intervals are rejected with line numbers.

Run the seeded benchmark twice to compare deterministic decision summaries. Timing is informational and naturally varies; retained distribution and counts must match:

```sh
go run ./cmd/bench -seed 335 -traces 10000 > run1.json
go run ./cmd/bench -seed 335 -traces 10000 > run2.json
```

The JSON summary reports decision latency, buffered-byte high-water mark, and retained trace span-count distribution. Buffer bounds, expiry, late arrivals (which form a new trace after expiry), and all-or-none forwarding are covered by tests.
