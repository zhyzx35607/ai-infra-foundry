# Token-Budgeted Inference Admission Engine

A deterministic Go library and JSONL replay CLI for queue admission decisions. Each request is charged its prompt estimate plus its maximum generation estimate before entry, so generation work cannot silently exceed a tenant's budget. `Reserve` atomically charges budget until explicit release or expiry; `Replay` models capacity and queue bounds in timestamp/input order.

Trace format: one `{"config": ...}` record followed by `{"request": ...}` records. Times are Unix seconds on a simulated clock. Config contains `capacity` (serving slots), `queue_capacity` (waiting slots), optional `reserved_capacity` (capacity reserved from non-priority borrowing), and tenant `budget`/optional `reserved` token limits. Requests contain `id`, `tenant`, arrival `at`, optional latest completion `deadline`, prompt/generation token estimates, and predicted `service_seconds`.

Run `go run ./cmd/admission-replay testdata/replay.jsonl`; the JSON report includes decisions and reasons, queue peak, deadline outcomes, and tenant budget utilization. Run `go test ./...` and `go vet ./...` for verification.
