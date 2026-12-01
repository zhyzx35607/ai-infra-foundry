# Deterministic token-bucket simulator

This Go module simulates FIFO admission through hierarchical token buckets. Policy capacity, request cost, and refill are integer token units. Refill rates are tokens per second, timestamps and delays are nanoseconds. Requests are ordered by arrival timestamp and original JSONL order. A delayed request holds its place in the queue. A request larger than any bucket in its ancestry is rejected immediately.

Each admitted request consumes its cost from its selected bucket and every ancestor. Bucket summaries include refill added to usable balances, consumed tokens, final balance, and consumed/capacity utilization. The result includes per-request status and delay, a boundable count of processed simulation events, and per-request fairness. Jain's index is computed over each request's admitted cost divided by its weighted requested cost; requests receiving no service contribute zero. The weighted service ratio is the mean of those same satisfaction ratios multiplied by each request's weight.

## JSONL replay

The first record must define a policy. Subsequent records define requests.

```json
{"policy":{"buckets":[{"id":"org","capacity":100,"refill_rate":20},{"id":"api","parent":"org","capacity":10,"refill_rate":5}]}}
{"request":{"id":"call-1","at":0,"bucket":"api","cost":3,"weight":1}}
```

Run `go run ./cmd/token-sim -input workload.jsonl`. The CLI also accepts `-input -` for standard input. Use `-compare policy.json` to simulate the same requests against a second policy and emit both results.

## Synthetic workloads

`go run ./cmd/token-sim -generate 1000 -seed 42 -bucket api -max-at 10000000000 -max-cost 5` creates a deterministic workload under a built-in policy. Reusing the seed and parameters produces the same requests and outcomes.

`Simulate` accepts `Config{MaxEvents: n}` to bound event processing. The default is one million events.

## Verification

```sh
go test ./...
go vet ./...
```
