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

Policy predicates compose with OR: an error span, configured status code, span duration at or above `-latency`, or matching `-keep-attribute key=value` keeps the complete trace. Traces without a matching policy are dropped when their idle timeout expires. `/metrics` exposes Prometheus text counters and current buffered trace/byte gauges.

`-max-traces`, `-max-bytes`, and `-max-trace-bytes` bound all trace state. `-overflow oldest` evicts the globally oldest incomplete trace; `-overflow drop-newest` rejects the most recently observed trace. A trace exceeding its own byte limit is dropped as a whole. SIGINT/SIGTERM stops accepting requests and flushes buffered traces through the same policies within the shutdown deadline; unmatched traces are counted as shutdown drops. Requests are limited to 16 MiB.

The concurrent local load sender accepts `-url`, `-requests`, and `-concurrency`:

```sh
go run ./cmd/load -url http://127.0.0.1:4318/v1/traces -requests 500 -concurrency 16
```
