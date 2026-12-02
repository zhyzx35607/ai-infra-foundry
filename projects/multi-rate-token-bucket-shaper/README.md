# Multi-Rate Token-Bucket Traffic Shaper

A deterministic trace simulator for nested token-bucket budgets and bounded request queues. Inputs use JSON Lines with one configuration record followed by request records. Each file describes one scenario and can be replayed independently.

## Workload JSONL

The first line is a configuration object. It contains `type: "config"`, a scenario `name`, integer `seed`, `policy` (`fifo` or `deadline`), integer `queue_capacity`, `overflow` (`drop_newest` or `drop_oldest`), and a `buckets` array. Each bucket defines `name`, `scope` (`global` or `tenant`), integer `rate_tokens`, integer `period_ns`, and integer `capacity`. A global bucket applies to all requests. Each tenant bucket is instantiated separately for each tenant. A request must be admitted by every applicable bucket. Buckets begin full.

To generate a trace instead of supplying request records, add an optional `workload` object with `tenants`, `request_count`, `start_ns`, `interval_ns`, `jitter_ns`, `min_cost`, `max_cost`, and optional `deadline_slack_ns`. The seed drives a fixed integer PRNG for tenant, cost, and arrival-jitter selection. Generated IDs follow their generation index. Do not combine a generated workload with explicit request records.

Each later line is a request object with `type: "request"`, unique `id`, integer arrival time `at` in nanoseconds, `tenant`, and positive integer `cost`. `deadline` is optional and is an absolute time in nanoseconds. FIFO policy serves by arrival order. Deadline policy serves by earliest deadline, with arrival order breaking ties. Requests without deadlines sort after finite deadlines.

Refill is tracked with integer time arithmetic, retaining fractional token progress between events. Capacity caps accumulated tokens. Requests that cannot be admitted immediately wait in the bounded queue under the selected scheduling and overflow policies.

Run a fixture with:

```sh
cargo run --offline --manifest-path projects/multi-rate-token-bucket-shaper/Cargo.toml -- replay projects/multi-rate-token-bucket-shaper/fixtures/burst.jsonl
```

The command emits deterministic JSONL results. Replaying a fixture twice with the same binary and options produces byte-identical output.

Use `--policy fifo` or `--policy deadline` to compare queue policies against the same trace. Use `--seed N` to regenerate a synthetic workload with another seed. For an explicit request trace, the seed is carried into the result as trace metadata. Omitting the input file reads JSONL from standard input.

The output includes one request result per input request with its decision time, queue delay, decision reason, and limiting buckets. Its summary reports admitted and dropped counts, admitted token throughput, p50/p95/p99 queue delay, Jain fairness across all input tenants, per-tenant admissions, and consumed-token utilization for each bucket.

## Example

```json
{"type":"config","name":"small-burst","seed":7,"policy":"fifo","queue_capacity":2,"overflow":"drop_newest","buckets":[{"name":"global","scope":"global","rate_tokens":1,"period_ns":1000000000,"capacity":2},{"name":"tenant","scope":"tenant","rate_tokens":1,"period_ns":1000000000,"capacity":1}]}
{"type":"request","id":"a","at":0,"tenant":"acme","cost":1}
{"type":"request","id":"b","at":0,"tenant":"acme","cost":1,"deadline":2000000000}
```

## Included traces

- `burst.jsonl` tests bucket capacity and queue overflow under an instantaneous burst.
- `sustained-overload.jsonl` runs multiple tenants above a shared long-run rate.
- `idle-refill.jsonl` leaves time between arrivals to expose refill behavior.
- `multi-tenant.jsonl` combines global and per-tenant limits with deadline-aware queueing.
