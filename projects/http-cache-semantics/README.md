# HTTP cache semantics

This standalone Go package evaluates whether a stored response can be reused, requires conditional revalidation, or must be fetched. It does not perform network I/O.

`Request` carries current request headers. `Response` carries the stored response headers, timing metadata, and the request headers associated with the stored representation. `Evaluate` takes the current time and whether the cache is shared. ETag takes precedence over Last-Modified when selecting a conditional validator.

Run the JSONL evaluator with `go run ./cmd/cache-eval < fixtures/cache-decisions.jsonl`. Each input line contains `request`, `response`, `now`, and optional `shared` fields. Output includes the decision, reason, freshness lifetime, corrected current age, and validator.

Run checks with `go test ./...` and `go vet ./...`.
