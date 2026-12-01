# Model Router

`model-router` is a standalone Go routing engine for inference endpoints. It filters endpoints by context size, output-token limits, input/output modalities, tool/JSON support, request price caps, and latency constraints. Remaining endpoints are ranked using a configurable weighted score over normalized estimated cost and EWMA latency.

Endpoint outcomes update latency estimates and consecutive failure counts. A provider circuit opens at the configured failure threshold and becomes eligible again after its cooldown. `Router.Plan` returns the selected provider, scored alternatives, rejection explanations, and a fallback attempt plan whose timeouts fit within the request's overall deadline (or latency budget).

Replay a JSON event/request trace with:

```sh
go run ./cmd/model-router -trace testdata/synthetic-trace.json
```

Durations in trace JSON are integer milliseconds. Each step has `at_ms` and exactly one of `event` or `request`. The report includes every decision, provider rejection/fallback reasons, and aggregate estimated cost and latency. The checked-in trace exercises deterministic cost/latency selection, capability filtering, circuit breaking, observed latency updates, and a deadline-limited fallback plan.

Run validation from this directory with `go test ./...` and `go vet ./...`.
